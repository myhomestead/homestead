use axum::body::Body;
use axum::http::{Request, StatusCode};
use homestead_core::Store;
use homestead_hub::{Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse, Url};

const ORIGIN: &str = "http://localhost:8787";
const SETUP_CODE: &str = "test-setup-code";

struct TestHub(axum::Router);

struct Reply {
    status: StatusCode,
    etag: Option<String>,
    body: Value,
}

impl TestHub {
    fn new() -> Self {
        Self::with(ORIGIN, false)
    }

    fn with(origin: &str, flat: bool) -> Self {
        let hub = Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: origin.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap();
        hub.set_flat_app_hosts(flat);
        hub.allow_local_app_documents();
        TestHub(homestead_hub::router(hub))
    }

    /// A Homestead that's set up, with Alex as admin. Returns Alex's token.
    async fn set_up() -> (Self, String) {
        let hub = Self::new();
        let r = hub
            .call(
                "POST",
                "/v1/homestead:setup",
                None,
                &[],
                Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let token = r.body["token"].as_str().unwrap().to_string();
        (hub, token)
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let res = self
            .0
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let etag = res
            .headers()
            .get("etag")
            .map(|v| v.to_str().unwrap().to_string());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        Reply { status, etag, body }
    }

    /// Creates an app with scopes and returns its token.
    async fn app(&self, admin: &str, id: &str, scopes: &[&str]) -> String {
        let r = self
            .call(
                "POST",
                &format!("/v1/apps?id={id}"),
                Some(admin),
                &[],
                Some(json!({"display_name": id, "scopes": scopes})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let r = self
            .call(
                "POST",
                &format!("/v1/apps/{id}:issueToken"),
                Some(admin),
                &[],
                None,
            )
            .await;
        r.body["token"].as_str().unwrap().to_string()
    }

    /// Adds a person and signs them in on a device through an invite.
    async fn person(&self, admin: &str, id: &str, role: &str) -> String {
        let r = self
            .call(
                "POST",
                &format!("/v1/people?id={id}"),
                Some(admin),
                &[],
                Some(json!({"display_name": id, "role": role})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let r = self
            .call(
                "POST",
                "/v1/invites",
                Some(admin),
                &[],
                Some(json!({"person": format!("people/{id}")})),
            )
            .await;
        let invite = r.body["id"].as_str().unwrap();
        let secret = r.body["secret"].as_str().unwrap();
        let r = self
            .call(
                "POST",
                &format!("/v1/invites/{invite}:claim"),
                None,
                &[],
                Some(json!({"secret": secret})),
            )
            .await;
        r.body["token"].as_str().unwrap().to_string()
    }

    /// Registers one or more test-only collections via `POST /v1/types`.
    /// Auto-registers `"places"` first if `"events"` or `"photos"` is requested.
    async fn register_types(&self, admin: &str, names: &[&str]) {
        let mut order: Vec<&str> = Vec::new();
        let needs_places = names.iter().any(|n| *n == "events" || *n == "photos");
        if needs_places {
            order.push("places");
        }
        for &name in names {
            if !order.contains(&name) {
                order.push(name);
            }
        }
        for name in order {
            let r = self
                .call(
                    "POST",
                    "/v1/types",
                    Some(admin),
                    &[],
                    Some(test_collection_json(name)),
                )
                .await;
            assert!(
                r.status == StatusCode::OK || r.status == StatusCode::CONFLICT,
                "register {name}: {} {}",
                r.status,
                r.body
            );
        }
    }
}

fn test_collection_json(name: &str) -> Value {
    match name {
        "places" => json!({
            "name": "places",
            "type_name": "place",
            "id_prefix": "pl",
            "fields": [
                {"name": "display_name", "kind": "string", "required": true},
                {"name": "address", "kind": "string"},
                {"name": "latitude", "kind": "number"},
                {"name": "longitude", "kind": "number"}
            ]
        }),
        "photos" => json!({
            "name": "photos",
            "type_name": "photo",
            "id_prefix": "ph",
            "fields": [
                {"name": "blob", "kind": "reference", "collection": "blobs", "required": true},
                {"name": "capture_time", "kind": "timestamp"},
                {"name": "caption", "kind": "string"},
                {"name": "people", "kind": "array", "of": {"kind": "reference", "collection": "people"}},
                {"name": "place", "kind": "reference", "collection": "places"}
            ]
        }),
        "events" => json!({
            "name": "events",
            "type_name": "event",
            "id_prefix": "ev",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "start_time", "kind": "timestamp", "required": true},
                {"name": "end_time", "kind": "timestamp"},
                {"name": "place", "kind": "reference", "collection": "places"},
                {"name": "attendees", "kind": "array", "of": {"kind": "reference", "collection": "people"}}
            ]
        }),
        "receipts" => json!({
            "name": "receipts",
            "type_name": "receipt",
            "id_prefix": "rc",
            "fields": [
                {"name": "merchant", "kind": "string", "required": true},
                {"name": "purchase_time", "kind": "timestamp", "required": true},
                {"name": "total", "kind": "money", "required": true},
                {"name": "tax", "kind": "money"},
                {"name": "line_item_count", "kind": "number"},
                {"name": "attachment", "kind": "reference", "collection": "blobs"}
            ]
        }),
        "transactions" => json!({
            "name": "transactions",
            "type_name": "transaction",
            "id_prefix": "tx",
            "fields": [
                {"name": "description", "kind": "string", "required": true},
                {"name": "post_time", "kind": "timestamp", "required": true},
                {"name": "amount", "kind": "money", "required": true},
                {"name": "account", "kind": "string"}
            ]
        }),
        "tasks" => json!({
            "name": "tasks",
            "type_name": "task",
            "id_prefix": "tk",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "list", "kind": "string"},
                {"name": "done", "kind": "bool"},
                {"name": "due_time", "kind": "timestamp"},
                {"name": "complete_time", "kind": "timestamp"},
                {"name": "assignees", "kind": "array", "of": {"kind": "reference", "collection": "people"}},
                {"name": "notes", "kind": "string"}
            ]
        }),
        "documents" => json!({
            "name": "documents",
            "type_name": "document",
            "id_prefix": "dc",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "blob", "kind": "reference", "collection": "blobs"},
                {"name": "kind", "kind": "string"}
            ]
        }),
        other => panic!("unknown test collection: {other}"),
    }
}

fn costco() -> Value {
    json!({
        "merchant": "Costco",
        "purchase_time": "2026-10-09T10:30:00-07:00",
        "total": {"amount": 412.88, "currency_code": "USD"},
        "ext": {"shopping": {"list": "Weekly groceries"}}
    })
}

fn ids(r: &Reply) -> Vec<Value> {
    r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].clone())
        .collect()
}

#[tokio::test]
async fn setup_needs_the_code_and_runs_once() {
    let hub = TestHub::new();
    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.body["setup_complete"], false);

    let mut body = json!({"setup_code": "wrong", "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"});
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[], Some(body.clone()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    body["setup_code"] = SETUP_CODE.into();
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[], Some(body.clone()))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[], Some(body))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.body["display_name"], "Ellis Homestead");
    assert_eq!(r.body["setup_complete"], true);
}

#[tokio::test]
async fn passkey_registration_and_sign_in() {
    let (hub, setup_token) = TestHub::set_up().await;
    let origin = Url::parse(ORIGIN).unwrap();
    let mut authenticator = WebauthnAuthenticator::new(SoftPasskey::new(true));

    let r = hub
        .call(
            "POST",
            "/v1/people/alex:startPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"display_name": "MacBook"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options: CreationChallengeResponse =
        serde_json::from_value(r.body["options"].clone()).unwrap();
    let credential = authenticator
        .do_registration(origin.clone(), options)
        .unwrap();
    let r = hub
        .call(
            "POST",
            "/v1/people/alex:finishPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"ceremony_id": r.body["ceremony_id"], "credential": credential})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["display_name"], "MacBook");
    assert!(
        r.body.get("data").is_none(),
        "credential data must not leak"
    );

    let r = hub
        .call(
            "POST",
            "/v1/sessions:signOut",
            Some(&setup_token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&setup_token), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let r = hub
        .call(
            "POST",
            "/v1/sessions:startPasskeySignIn",
            None,
            &[],
            Some(json!({"person": "people/alex"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options: RequestChallengeResponse =
        serde_json::from_value(r.body["options"].clone()).unwrap();
    let assertion = authenticator.do_authentication(origin, options).unwrap();
    let ceremony = r.body["ceremony_id"].clone();
    let r = hub
        .call(
            "POST",
            "/v1/sessions:finishPasskeySignIn",
            None,
            &[],
            Some(
                json!({"ceremony_id": ceremony, "credential": assertion, "device_name": "MacBook"}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let session = r.body["token"].as_str().unwrap().to_string();

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&session), &[], None)
        .await;
    assert_eq!(r.body["principal"], "people/alex");
    assert_eq!(r.body["role"], "admin");

    // A ceremony can't be replayed.
    let r = hub
        .call(
            "POST",
            "/v1/sessions:finishPasskeySignIn",
            None,
            &[],
            Some(json!({"ceremony_id": ceremony, "credential": assertion})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);

    let r = hub
        .call("GET", "/v1/people/alex/devices", Some(&session), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn records_need_sign_in_and_record_who_changed_them() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts", "transactions"]).await;
    let r = hub.call("GET", "/v1/receipts", None, &[], None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let shopping = hub.app(&admin, "shopping", &["receipts:write"]).await;
    let finance = hub
        .app(&admin, "finance", &["receipts:write", "transactions:write"])
        .await;

    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=costco-oct-9",
            Some(&shopping),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["path"], "receipts/costco-oct-9");
    assert_eq!(r.etag.as_deref(), Some("\"r1\""));

    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/costco-oct-9",
            Some(&finance),
            &[("if-match", "\"r1\"")],
            Some(json!({"ext": {"finance": {"category": "Groceries"}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["ext"]["shopping"]["list"], "Weekly groceries");

    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/costco-oct-9",
            Some(&shopping),
            &[("if-match", "\"r1\"")],
            Some(json!({"merchant": "Sam's"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);

    hub.call(
        "DELETE",
        "/v1/receipts/costco-oct-9",
        Some(&admin),
        &[],
        None,
    )
    .await;
    hub.call(
        "POST",
        "/v1/receipts/costco-oct-9:undelete",
        Some(&admin),
        &[],
        None,
    )
    .await;

    let r = hub
        .call(
            "GET",
            "/v1/receipts/costco-oct-9/revisions",
            Some(&admin),
            &[],
            None,
        )
        .await;
    let actors: Vec<_> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["actor"].as_str().unwrap())
        .collect();
    assert_eq!(
        actors,
        [
            "people/alex",
            "people/alex",
            "apps/finance",
            "apps/shopping"
        ]
    );
}

#[tokio::test]
async fn apps_only_touch_what_their_scopes_allow() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let reader = hub.app(&admin, "budget", &["receipts:read"]).await;
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let mut mine = costco();
    mine["owner"] = "people/alex".into();
    hub.call("POST", "/v1/receipts?id=r2", Some(&admin), &[], Some(mine))
        .await;

    let r = hub
        .call("GET", "/v1/receipts", Some(&reader), &[], None)
        .await;
    assert_eq!(ids(&r), [json!("r1")], "apps see household records only");

    let r = hub
        .call("GET", "/v1/receipts/r2", Some(&reader), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = hub
        .call("POST", "/v1/receipts", Some(&reader), &[], Some(costco()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/photos", Some(&reader), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub.call("GET", "/v1/apps", Some(&reader), &[], None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    hub.call("DELETE", "/v1/apps/budget", Some(&admin), &[], None)
        .await;
    let r = hub
        .call("GET", "/v1/receipts", Some(&reader), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn guests_claim_invites_on_a_few_devices() {
    let (hub, admin) = TestHub::set_up().await;
    hub.call(
        "POST",
        "/v1/people?id=june",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Grandma June", "role": "guest"})),
    )
    .await;
    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june", "max_devices": 2})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_string();
    let secret = r.body["secret"].as_str().unwrap().to_string();
    assert_eq!(
        r.body["invite_link"].as_str().unwrap(),
        format!("{ORIGIN}/i/{id}#{secret}")
    );

    let claim = |s: &str, device: &str| json!({"secret": s, "device_name": device});
    let url = format!("/v1/invites/{id}:claim");
    let r = hub
        .call("POST", &url, None, &[], Some(claim("nope", "x")))
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    let phone = hub
        .call("POST", &url, None, &[], Some(claim(&secret, "iPhone")))
        .await;
    assert_eq!(phone.status, StatusCode::OK);
    let phone = phone.body["token"].as_str().unwrap().to_string();
    hub.call("POST", &url, None, &[], Some(claim(&secret, "iPad")))
        .await;
    let r = hub
        .call("POST", &url, None, &[], Some(claim(&secret, "forwarded")))
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&phone), &[], None)
        .await;
    assert_eq!(r.body["role"], "guest");
    let r = hub
        .call("GET", "/v1/receipts", Some(&phone), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "guests only see shared pages"
    );

    let r = hub
        .call("GET", "/v1/people/june/devices", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2);
    hub.call(
        "POST",
        "/v1/people/june:revokeAllAccess",
        Some(&admin),
        &[],
        None,
    )
    .await;
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&phone), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn members_share_one_set_of_records() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let maya = hub.person(&admin, "maya", "member").await;
    hub.call(
        "POST",
        "/v1/receipts?id=shared",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let r = hub
        .call("GET", "/v1/receipts", Some(&maya), &[], None)
        .await;
    assert_eq!(ids(&r), [json!("shared")]);

    // One set of data for now: nothing belongs to just one person.
    let mut hers = costco();
    hers["owner"] = "people/maya".into();
    let r = hub
        .call("POST", "/v1/receipts", Some(&maya), &[], Some(hers))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/shared",
            Some(&maya),
            &[],
            Some(json!({"owner": "people/alex"})),
        )
        .await;
    assert_ne!(r.status, StatusCode::OK);
    let r = hub
        .call(
            "POST",
            "/v1/people",
            Some(&maya),
            &[],
            Some(json!({"display_name": "Friend", "role": "admin"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "members can't add people");
    let r = hub
        .call("GET", "/v1/people/alex/devices", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/people/maya/devices", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn list_with_cel_filter_and_paging() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    for (amount, when) in [
        (214.37, "2026-11-14T18:00:00Z"),
        (412.88, "2026-10-09T17:30:00Z"),
        (89.10, "2026-09-01T00:00:00Z"),
    ] {
        let mut body = costco();
        body["total"]["amount"] = amount.into();
        body["purchase_time"] = when.into();
        hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(body))
            .await;
    }
    let filter = "merchant%20==%20%22Costco%22%20%26%26%20total.amount%20%3E%20100";
    let base = format!("/v1/receipts?filter={filter}&order_by=-purchase_time&max_page_size=1");
    let page = hub.call("GET", &base, Some(&admin), &[], None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.body["results"][0]["total"]["amount"], 214.37);
    let token = page.body["next_page_token"].as_str().unwrap();
    let page2 = hub
        .call(
            "GET",
            &format!("{base}&page_token={token}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(page2.body["results"][0]["total"]["amount"], 412.88);
    assert!(page2.body.get("next_page_token").is_none());
}

#[tokio::test]
async fn errors_are_problem_details() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let r = hub
        .call("GET", "/v1/receipts/nope", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["title"], "Not found");

    let r = hub
        .call(
            "POST",
            "/v1/receipts",
            Some(&admin),
            &[],
            Some(json!({"merchant": "Costco", "category": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body["detail"].as_str().unwrap().contains("category"));

    let r = hub
        .call("GET", "/v1/widgets", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=Bad_ID",
            Some(&admin),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let r = hub
        .call("GET", "/v1/receipts", Some("hss_not-a-token"), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn access_changes_are_logged_and_attempts_are_limited() {
    let (hub, admin) = TestHub::set_up().await;
    hub.app(&admin, "finance", &["receipts:read"]).await;
    let r = hub
        .call("GET", "/v1/auth-events", Some(&admin), &[], None)
        .await;
    let actions: Vec<_> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        ["app.token_issue", "app.create", "homestead.setup"]
    );

    for _ in 0..10 {
        hub.call(
            "POST",
            "/v1/invites/nope:claim",
            None,
            &[],
            Some(json!({"secret": "x"})),
        )
        .await;
    }
    let r = hub
        .call(
            "POST",
            "/v1/invites/nope:claim",
            None,
            &[],
            Some(json!({"secret": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);

    let r = hub
        .call(
            "PATCH",
            "/v1/people/alex",
            Some(&admin),
            &[],
            Some(json!({"role": "member"})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::PRECONDITION_FAILED,
        "the last admin stays"
    );
}

#[tokio::test]
async fn files_upload_and_download() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["photos"]).await;
    let photos = hub
        .app(&admin, "photos", &["blobs:write", "photos:write"])
        .await;

    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {photos}"))
        .header("content-type", "image/png")
        .body(Body::from(&b"\x89PNG fake"[..]))
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let blob: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let path = blob["path"].as_str().unwrap().to_string();

    let r = hub
        .call(
            "POST",
            "/v1/photos",
            Some(&photos),
            &[],
            Some(json!({"blob": path, "caption": "Beach"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let req = Request::builder()
        .uri(format!("/v1/{path}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], b"\x89PNG fake");

    // HTML never renders on the hub's origin.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "text/html")
        .body(Body::from("<script>alert(1)</script>"))
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    let html: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let req = Request::builder()
        .uri(format!("/v1/{}:download", html["path"].as_str().unwrap()))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.headers()["content-disposition"], "attachment");
    assert_eq!(res.headers()["content-type"], "application/octet-stream");

    // Files belong to the household too, for now.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs?owner=people/alex")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "image/png")
        .body(Body::from("x"))
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let r = hub.call("GET", "/v1/blobs", Some(&photos), &[], None).await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn apps_only_write_their_own_extension_fields() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let shopping = hub.app(&admin, "shopping", &["receipts:write"]).await;
    let finance = hub.app(&admin, "finance", &["receipts:write"]).await;
    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=r1",
            Some(&shopping),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/r1",
            Some(&finance),
            &[],
            Some(json!({"ext": {"shopping": null}})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "finance can't erase shopping's fields"
    );
    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/r1",
            Some(&finance),
            &[],
            Some(json!({"ext": {"finance": {"category": "Groceries"}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let mut bad = costco();
    bad["ext"] = json!({"finance": {"x": 1}});
    let r = hub
        .call("POST", "/v1/receipts", Some(&shopping), &[], Some(bad))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

pub fn bundle(id: &str, version: &str, manifest_extra: Value, files: &[(&str, &str)]) -> Value {
    use base64::Engine;
    let mut manifest = json!({
        "manifest_version": 1, "id": id, "display_name": id, "version": version,
    });
    for (k, v) in manifest_extra.as_object().unwrap() {
        manifest[k] = v.clone();
    }
    let enc = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
    let mut out = serde_json::Map::new();
    out.insert(
        "manifest.json".into(),
        enc(manifest.to_string().as_bytes()).into(),
    );
    for (path, content) in files {
        out.insert(path.to_string(), enc(content.as_bytes()).into());
    }
    json!({"files": out})
}

#[tokio::test]
async fn admins_install_upgrade_roll_back_and_uninstall_apps() {
    let (hub, admin) = TestHub::set_up().await;
    let v1 = bundle(
        "chores",
        "1.0.0",
        json!({"permissions": ["events:read"], "pages": {"entry": "index.html"}}),
        &[("index.html", "v1")],
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(v1.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["permissions"][0], "Read events");

    let member = hub.person(&admin, "maya", "member").await;
    let r = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&member),
            &[],
            Some(v1.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "only admins install");

    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(v1))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["version"], "1.0.0");

    let v2 = bundle(
        "chores",
        "1.1.0",
        json!({"permissions": ["events:write"], "pages": {"entry": "index.html"}}),
        &[("index.html", "v2")],
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(v2.clone()),
        )
        .await;
    assert_eq!(r.body["new_scopes"], json!(["events:write"]));
    hub.call("POST", "/v1/apps:install", Some(&admin), &[], Some(v2))
        .await;

    let r = hub
        .call("GET", "/v1/apps/chores/versions", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"][0]["version"], "1.1.0");
    assert_eq!(r.body["results"][0]["current"], true);
    assert!(r.body["results"][0]["signature"].as_str().unwrap().len() > 40);

    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:rollback",
            Some(&admin),
            &[],
            Some(json!({"version": "1.0.0"})),
        )
        .await;
    assert_eq!(r.body["version"], "1.0.0");

    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert!(r.body["bundle_public_key"].as_str().unwrap().len() > 20);

    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:uninstall",
            Some(&admin),
            &[],
            Some(json!({"data": "delete"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let bad = bundle(
        "broken",
        "1.0.0",
        json!({"pages": {"entry": "missing.html"}}),
        &[],
    );
    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(bad))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

async fn install(hub: &TestHub, admin: &str, bundle: Value) {
    let r = hub
        .call("POST", "/v1/apps:install", Some(admin), &[], Some(bundle))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn handlers_run_on_demand_with_the_apps_permissions() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts", "events"]).await;
    let handler = r#"
        function run(event) {
          const { results } = homestead.records.list("receipts", { filter: "total.amount > 100" });
          homestead.log("big receipts:", results.length);
          const ev = homestead.records.create("events", {
            title: "Review " + results.length + " receipts",
            start_time: "2026-12-01T17:00:00Z",
            ext: { tally: { source: event.input.source } },
          });
          return { count: results.length, created: ev.path };
        }
    "#;
    install(
        &hub,
        &admin,
        bundle(
            "tally",
            "1.0.0",
            json!({"permissions": ["receipts:read", "events:write"], "handlers": [{"id": "count", "file": "count.js"}]}),
            &[("count.js", handler)],
        ),
    )
    .await;
    hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(costco()))
        .await;

    let r = hub
        .call(
            "POST",
            "/v1/apps/tally:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "count", "input": {"source": "test"}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["status"], "succeeded", "{}", r.body);
    assert_eq!(r.body["result"]["count"], 1);
    assert_eq!(r.body["logs"][0], "big receipts: 1");

    let path = r.body["result"]["created"].as_str().unwrap().to_string();
    let r = hub
        .call(
            "GET",
            &format!("/v1/{path}/revisions"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["actor"], "apps/tally");

    let r = hub
        .call("GET", "/v1/apps/tally/runs", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn triggers_fire_when_records_change() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let handler = r#"
        function run(event) {
          homestead.records.update(event.path, { ext: { tagger: { big: event.record.total.amount > 100 } } });
        }
    "#;
    install(
        &hub,
        &admin,
        bundle(
            "tagger",
            "1.0.0",
            json!({"permissions": ["receipts:write"], "handlers": [{"id": "tag", "file": "tag.js", "triggers": [{"collection": "receipts", "on": ["create"]}]}]}),
            &[("tag.js", handler)],
        ),
    )
    .await;
    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=r1",
            Some(&admin),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    let mut tagged = Value::Null;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = hub
            .call("GET", "/v1/receipts/r1", Some(&admin), &[], None)
            .await;
        if !r.body["ext"]["tagger"].is_null() {
            tagged = r.body["ext"]["tagger"].clone();
            break;
        }
    }
    assert_eq!(tagged, json!({"big": true}));
    // The app's own update didn't trigger it again.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let r = hub
        .call("GET", "/v1/apps/tagger/runs", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["results"][0]["event_type"], "record.create");
}

#[tokio::test]
async fn app_pages_are_served_on_their_own_origin() {
    let (hub, admin) = TestHub::set_up().await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["events:read"], "pages": {"entry": "index.html"}, "handlers": [{"id": "h", "file": "secret.js"}]}),
            &[("index.html", "<h1>Chores</h1>"), ("app.js", "console.log(1)"), ("secret.js", "function run(){}")],
        ),
    )
    .await;
    let get = |host: &'static str, path: &'static str| {
        let router = hub.0.clone();
        async move {
            let req = Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap()
        }
    };
    let res = get("chores.apps.localhost:8787", "/").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/html; charset=utf-8");
    assert!(res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("default-src 'self'"));
    assert!(res.headers().contains_key("x-homestead-bundle-signature"));
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"<h1>Chores</h1>");

    assert_eq!(
        get("chores.apps.localhost:8787", "/app.js").await.status(),
        StatusCode::OK
    );
    let sdk = get("chores.apps.localhost:8787", "/_homestead/sdk.js").await;
    assert_eq!(sdk.status(), StatusCode::OK);
    assert_eq!(
        sdk.headers()["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        get("chores.apps.localhost:8787", "/secret.js")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get("chores.apps.localhost:8787", "/manifest.json")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get("localhost:8787", "/index.html").await.status(),
        StatusCode::OK,
        "the hub's own root is the console"
    );
    assert_eq!(
        get("nope.apps.localhost:8787", "/").await.status(),
        StatusCode::NOT_FOUND
    );
}

async fn raw(hub: &TestHub, req: Request<Body>) -> axum::response::Response {
    hub.0.clone().oneshot(req).await.unwrap()
}

async fn upload(hub: &TestHub, token: &str, bytes: &'static [u8]) -> String {
    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "image/png")
        .body(Body::from(bytes))
        .unwrap();
    let res = raw(hub, req).await;
    let v: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    v["path"].as_str().unwrap().to_string()
}

fn fragment_token(location: &str) -> String {
    location
        .split("#homestead_token=")
        .nth(1)
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn guests_go_from_invite_link_to_a_shared_page() {
    let (hub, admin) = TestHub::set_up().await;
    let publish = r#"
        function run(event) {
          return homestead.surfaces.publish("weekly", {
            people: ["people/june"],
            data: { title: "This week", photos: event.input.photos },
            files: event.input.photos,
          });
        }
    "#;
    let check =
        r#"function run(event) { return homestead.surfaces.get(event.input.share).responses; }"#;
    install(
        &hub,
        &admin,
        bundle(
            "digest",
            "1.0.0",
            json!({
                "permissions": ["photos:read", "blobs:read"],
                "handlers": [{"id": "publish", "file": "publish.js"}, {"id": "check", "file": "check.js"}],
                "surfaces": [{"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}]
            }),
            &[("publish.js", publish), ("check.js", check), ("weekly.html", "<h1>Weekly</h1>")],
        ),
    )
    .await;
    hub.call(
        "POST",
        "/v1/people?id=june",
        Some(&admin),
        &[],
        Some(json!({"display_name": "June", "role": "guest"})),
    )
    .await;
    let shared = upload(&hub, &admin, b"shared photo").await;
    let private = upload(&hub, &admin, b"not shared").await;

    let r = hub
        .call(
            "POST",
            "/v1/apps/digest:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "publish", "input": {"photos": [shared]}})),
        )
        .await;
    assert_eq!(r.body["status"], "succeeded", "{}", r.body);
    let share = r.body["result"]["path"].as_str().unwrap().to_string();
    let share_id = share.strip_prefix("shares/").unwrap().to_string();

    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june", "share": share})),
        )
        .await;
    let invite = r.body["id"].as_str().unwrap().to_string();
    let secret = r.body["secret"].as_str().unwrap().to_string();

    // The landing page waits for a tap and runs only its own script.
    let res = raw(
        &hub,
        Request::builder()
            .uri(format!("/i/{invite}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let csp = res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("script-src 'nonce-"));
    let html =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("Ellis Homestead invited you"));

    // Tapping Open claims the invite with a cookie.
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/invites/{invite}:claim"))
        .header("content-type", "application/json")
        .header("x-homestead-request", "1")
        .body(Body::from(
            json!({"secret": secret, "set_cookie": true}).to_string(),
        ))
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let set_cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"));
    let cookie = set_cookie.split(';').next().unwrap().to_string();
    let body: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["share"], share);

    // A cookie alone can't make changes.
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/shares/{share_id}:respond"))
        .header("cookie", &cookie)
        .header("content-type", "application/json")
        .body(Body::from(json!({"response": "x"}).to_string()))
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::FORBIDDEN);

    // Opening the share goes to the app's own origin with a share token.
    let req = Request::builder()
        .uri(format!("/v1/shares/{share_id}:open"))
        .header("cookie", &cookie)
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    assert!(location.starts_with(&format!(
        "http://digest.apps.localhost:8787/weekly.html?share={share_id}#homestead_token=hsv_"
    )));
    let token = fragment_token(&location);

    let r = hub
        .call(
            "GET",
            &format!("/v1/shares/{share_id}:content"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["data"]["title"], "This week");
    assert_eq!(r.body["display_name"], "This week's photos");

    let dl = |path: String, t: String| {
        let router = hub.0.clone();
        async move {
            let req = Request::builder()
                .uri(format!("/v1/{path}:download?access_token={t}"))
                .body(Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap().status()
        }
    };
    assert_eq!(dl(shared.clone(), token.clone()).await, StatusCode::OK);
    assert_eq!(
        dl(private.clone(), token.clone()).await,
        StatusCode::FORBIDDEN
    );
    let r = hub
        .call("GET", "/v1/receipts", Some(&token), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "a share token reads only its share"
    );

    let r = hub
        .call(
            "POST",
            &format!("/v1/shares/{share_id}:respond"),
            Some(&token),
            &[],
            Some(json!({"response": {"heart": true}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call(
            "POST",
            "/v1/apps/digest:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "check", "input": {"share": share}})),
        )
        .await;
    assert_eq!(r.body["result"][0]["person"], "people/june");
    assert_eq!(r.body["result"][0]["response"]["heart"], true);

    // Revoking ends it.
    hub.call(
        "DELETE",
        &format!("/v1/shares/{share_id}"),
        Some(&admin),
        &[],
        None,
    )
    .await;
    let r = hub
        .call(
            "GET",
            &format!("/v1/shares/{share_id}:content"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn app_pages_get_tokens_that_act_for_the_signed_in_person() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["receipts:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    hub.call(
        "POST",
        "/v1/receipts?id=shared",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let maya = hub.person(&admin, "maya", "member").await;

    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html%3Fv%3D1")
        .header("cookie", format!("hs_session={maya}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    assert!(
        location
            .starts_with("http://chores.apps.localhost:8787/index.html?v=1#homestead_token=hsp_"),
        "{location}"
    );
    let page = fragment_token(&location);

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&page), &[], None)
        .await;
    assert_eq!(r.body["principal"], "apps/chores");
    assert_eq!(r.body["acting_for"], "people/maya");
    let r = hub
        .call("GET", "/v1/receipts", Some(&page), &[], None)
        .await;
    let mut seen: Vec<String> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().into())
        .collect();
    seen.sort();
    assert_eq!(seen, ["shared"], "the app sees the household's records");
    let r = hub
        .call("POST", "/v1/receipts", Some(&page), &[], Some(costco()))
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "and only reads, as the app was granted"
    );

    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=//evil.example")
        .header("cookie", format!("hs_session={maya}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn sandboxes_are_separate_homesteads_with_sample_data() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["events", "receipts"]).await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["events:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    let member = hub.person(&admin, "maya", "member").await;
    let r = hub
        .call("POST", "/v1/sandboxes", Some(&member), &[], Some(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let builder = hub
        .app(&admin, "builder", &["sandboxes:write", "schema:read"])
        .await;
    let r = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&builder),
            &[],
            Some(json!({"copy_apps": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sid = r.body["id"].as_str().unwrap().to_string();
    let token = r.body["token"].as_str().unwrap().to_string();
    assert_eq!(r.body["copied_apps"], json!(["apps/chores"]));
    assert_eq!(r.body["sample_data"]["receipts"], 8);

    let r = hub
        .call(
            "GET",
            &format!("/sandboxes/{sid}/v1/receipts"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 8);
    let r = hub
        .call("GET", "/v1/receipts", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.body["results"].as_array().unwrap().len(),
        0,
        "the real Homestead is untouched"
    );
    let r = hub
        .call("GET", "/v1/receipts", Some(&token), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "sandbox tokens don't work on the real Homestead"
    );

    let req = Request::builder()
        .uri("/")
        .header("host", format!("chores--{sid}.apps.localhost:8787"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"<h1>Chores</h1>");

    let r = hub
        .call("GET", "/v1/sandboxes", Some(&builder), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
    hub.call(
        "DELETE",
        &format!("/v1/sandboxes/{sid}"),
        Some(&builder),
        &[],
        None,
    )
    .await;
    let r = hub
        .call(
            "GET",
            &format!("/sandboxes/{sid}/v1/receipts"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn agents_propose_changes_and_admins_approve_or_undo_them() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let steward = hub
        .app(&admin, "steward", &["receipts:read", "proposals:write"])
        .await;
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    hub.call(
        "POST",
        "/v1/receipts?id=r2",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;

    // The steward can read but not write receipts, so it proposes.
    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/r2",
            Some(&steward),
            &[],
            Some(json!({"ext": {"steward": {"same_as": "receipts/r1"}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&steward),
            &[],
            Some(json!({
                "kind": "record_changes",
                "title": "Merge a duplicate Costco receipt",
                "summary": "r2 matches r1 by merchant, date and total.",
                "changes": [
                    {"op": "update", "path": "receipts/r1", "patch": {"ext": {"steward": {"merged_from": "receipts/r2"}}}},
                    {"op": "delete", "path": "receipts/r2"}
                ]
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["state"], "open");
    assert_eq!(r.body["preview"]["changes"][1]["op"], "delete");
    let id = r.body["id"].as_str().unwrap().to_string();

    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:approve"),
            Some(&steward),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "agents can't approve");

    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:approve"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["state"], "applied", "{}", r.body);
    let r = hub
        .call("GET", "/v1/receipts", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        r.body["results"][0]["ext"]["steward"]["merged_from"],
        "receipts/r2"
    );

    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:revert"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["state"], "reverted", "{}", r.body);
    let r = hub
        .call("GET", "/v1/receipts", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2);
    let r = hub
        .call("GET", "/v1/receipts/r1", Some(&admin), &[], None)
        .await;
    assert!(
        r.body["ext"].get("steward").is_none(),
        "undo restored the record"
    );
}

#[tokio::test]
async fn a_failed_proposal_changes_nothing() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let r = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&admin),
            &[],
            Some(
                json!({"kind": "record_changes", "title": "Two deletes", "changes": [
                    {"op": "update", "path": "receipts/r1", "patch": {"merchant": "Changed"}},
                    {"op": "delete", "path": "receipts/r1"},
                    {"op": "delete", "path": "receipts/r1"}
                ]}),
            ),
        )
        .await;
    let id = r.body["id"].as_str().unwrap().to_string();
    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:approve"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["state"], "failed", "{}", r.body);
    let r = hub
        .call("GET", "/v1/receipts/r1", Some(&admin), &[], None)
        .await;
    assert!(r.body.get("delete_time").is_none());
    assert_eq!(r.body["merchant"], "Costco");
}

#[tokio::test]
async fn members_propose_app_installs() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;
    let app = bundle(
        "chores",
        "1.0.0",
        json!({"permissions": ["events:write"], "pages": {"entry": "index.html"}}),
        &[("index.html", "hi")],
    );
    let mut body = app.clone();
    body["kind"] = "app_install".into();
    body["title"] = "Install Chores".into();
    let r = hub
        .call("POST", "/v1/proposals", Some(&maya), &[], Some(body))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["preview"]["permissions"][0],
        "Read and change events"
    );
    let id = r.body["id"].as_str().unwrap().to_string();

    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:approve"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["state"], "applied", "{}", r.body);
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["version"], "1.0.0");

    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:revert"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["state"], "reverted");
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "undoing a first install uninstalls it"
    );

    let r = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&maya),
            &[],
            Some(json!({"kind": "record_changes", "title": "x", "changes": []})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "members only propose apps");
}

async fn mcp(hub: &TestHub, token: &str, method: &str, params: Value) -> Value {
    let r = hub
        .call(
            "POST",
            "/mcp",
            Some(token),
            &[],
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.body
}

async fn tool(hub: &TestHub, token: &str, name: &str, args: Value) -> (bool, Value) {
    let r = mcp(
        hub,
        token,
        "tools/call",
        json!({"name": name, "arguments": args}),
    )
    .await;
    let text = r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let is_error = r["result"]["isError"].as_bool().unwrap();
    (
        is_error,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

#[tokio::test]
async fn a_builder_agent_builds_in_a_sandbox_and_proposes_over_mcp() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let agent = hub
        .app(
            &admin,
            "claude",
            &["schema:read", "sandboxes:write", "proposals:write"],
        )
        .await;

    let r = hub
        .call(
            "POST",
            "/mcp",
            None,
            &[],
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let init = mcp(&hub, &agent, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test"}})).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let r = hub
        .call(
            "POST",
            "/mcp",
            Some(&agent),
            &[],
            Some(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let list = mcp(&hub, &agent, "tools/list", json!({})).await;
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 37);

    let (err, docs) = tool(&hub, &agent, "read_docs", json!({})).await;
    assert!(!err && docs.as_str().unwrap().contains("the agent's guide"));
    let (err, shape) = tool(&hub, &agent, "describe_homestead", json!({})).await;
    assert!(!err, "{shape}");
    assert!(shape["core_types"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "receipts"));

    let (err, sb) = tool(&hub, &agent, "create_sandbox", json!({})).await;
    assert!(!err, "{sb}");
    assert!(
        sb.get("token").is_none(),
        "the sandbox token stays on the hub"
    );
    let sandbox = sb["id"].as_str().unwrap().to_string();

    let manifest = json!({
        "manifest_version": 1, "id": "spend", "display_name": "Spending", "version": "0.1.0",
        "permissions": ["receipts:read"], "pages": {"entry": "index.html"},
        "handlers": [{"id": "total", "file": "total.js"}]
    })
    .to_string();
    let handler = "function run() { const { results } = homestead.records.list('receipts', { max_page_size: 100 }); \
                   return results.reduce((s, r) => s + r.total.amount, 0); }";
    let files =
        json!({"manifest.json": manifest, "total.js": handler, "index.html": "<h1>Spending</h1>"});
    let (err, installed) = tool(
        &hub,
        &agent,
        "sandbox_install",
        json!({"sandbox": sandbox, "files": files}),
    )
    .await;
    assert!(!err, "{installed}");
    let preview = installed["preview_url"].as_str().unwrap();
    assert!(preview.starts_with(&format!("http://spend--{sandbox}.apps.")));
    // The link is signed in, and the page's calls go to the sandbox.
    let page_token = fragment_token(preview);
    assert!(page_token.starts_with("hsp_"));
    let r = hub
        .call(
            "GET",
            &format!("/sandboxes/{sandbox}/v1/receipts"),
            Some(&page_token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call("GET", "/v1/receipts", Some(&page_token), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "not on the real Homestead"
    );

    let (err, run) = tool(
        &hub,
        &agent,
        "sandbox_run_handler",
        json!({"sandbox": sandbox, "app": "spend", "handler": "total"}),
    )
    .await;
    assert!(!err, "{run}");
    assert_eq!(run["status"], "succeeded", "{run}");
    let total = run["result"].as_f64().unwrap();
    assert!(
        (total - 932.7).abs() < 0.01,
        "all eight sample receipts: {run}"
    );

    let (_, call) = tool(&hub, &agent, "sandbox_call", json!({"sandbox": sandbox, "method": "GET", "path": "receipts?filter=merchant%20%3D%3D%20%22Costco%22"})).await;
    assert_eq!(call["body"]["results"].as_array().unwrap().len(), 2);

    // Members see every receipt; a guest sees none.
    let (_, maya) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({"sandbox": sandbox, "method": "GET", "path": "receipts", "as": "people/maya"}),
    )
    .await;
    assert_eq!(maya["status"], 200, "{maya}");
    assert_eq!(
        maya["body"]["results"].as_array().unwrap().len(),
        8,
        "{maya}"
    );
    let (_, sam) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({"sandbox": sandbox, "method": "GET", "path": "receipts", "as": "people/sam"}),
    )
    .await;
    assert_eq!(sam["body"]["results"].as_array().unwrap().len(), 8, "{sam}");
    let (_, guest) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({"sandbox": sandbox, "method": "GET", "path": "receipts", "as": "people/june"}),
    )
    .await;
    assert_eq!(guest["status"], 403, "{guest}");
    // Headers pass through, so an agent can test If-Match.
    let first = call["body"]["results"][0]["path"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, stale) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({
        "sandbox": sandbox, "method": "PATCH", "path": first,
        "body": {"notes": "x"}, "headers": {"If-Match": "\"r99\""}}),
    )
    .await;
    assert_eq!(stale["status"], 412, "{stale}");

    let (err, page) = tool(
        &hub,
        &agent,
        "sandbox_preview",
        json!({"sandbox": sandbox, "app": "spend"}),
    )
    .await;
    assert!(!err, "{page}");
    assert_eq!(page["content"], "<h1>Spending</h1>");
    assert!(page["url"]
        .as_str()
        .unwrap()
        .contains("#homestead_token=hsp_"));

    let (err, check) = tool(&hub, &agent, "validate_app", json!({"files": files})).await;
    assert!(!err, "{check}");
    assert_eq!(check["permissions"][0], "Read receipts");

    let (err, proposal) = tool(
        &hub,
        &agent,
        "propose_app",
        json!({"title": "Install Spending", "summary": "Totals receipts.", "files": files}),
    )
    .await;
    assert!(!err, "{proposal}");
    assert_eq!(proposal["state"], "open");
    let id = proposal["id"].as_str().unwrap().to_string();

    let r = hub
        .call("GET", "/v1/apps/spend", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "nothing is installed until an admin approves"
    );
    hub.call(
        "POST",
        &format!("/v1/proposals/{id}:approve"),
        Some(&admin),
        &[],
        None,
    )
    .await;
    let (_, p) = tool(&hub, &agent, "get_proposal", json!({"id": id})).await;
    assert_eq!(p["state"], "applied");
    let r = hub
        .call("GET", "/v1/apps/spend", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["version"], "0.1.0");

    let reader = hub.app(&admin, "reader", &["receipts:read"]).await;
    let (err, msg) = tool(&hub, &reader, "create_sandbox", json!({})).await;
    assert!(err, "{msg}");
}

#[tokio::test]
async fn the_desktop_app_signs_in_locally_and_manages_the_homestead() {
    let hub = Hub::new(
        Store::open_in_memory().unwrap(),
        Config {
            origin: ORIGIN.into(),
            setup_code: Some(SETUP_CODE.into()),
            sandbox: None,
            local_key: Some("local-key-123".into()),
        },
    )
    .unwrap();
    let hub = TestHub(homestead_hub::router(hub));
    hub.call(
        "POST",
        "/v1/homestead:setup",
        None,
        &[],
        Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})),
    )
    .await;

    let sign_in = |peer: &str, key: &str, header: bool| {
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/sessions:localSignIn")
            .header("content-type", "application/json");
        if header {
            req = req.header("x-homestead-peer", "loopback");
        }
        let mut req = req
            .body(Body::from(
                json!({"key": key, "person": "people/alex"}).to_string(),
            ))
            .unwrap();
        let addr: std::net::SocketAddr = peer.parse().unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(addr));
        req
    };
    let res = raw(&hub, sign_in("192.168.1.20:5000", "local-key-123", true)).await;
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "a spoofed peer header is stripped"
    );
    let res = raw(&hub, sign_in("127.0.0.1:5000", "wrong", false)).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = raw(&hub, sign_in("127.0.0.1:5000", "local-key-123", false)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("set-cookie").is_some());
    let body: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let admin = body["token"].as_str().unwrap().to_string();
    hub.register_types(&admin, &["receipts"]).await;

    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({"display_name": "The Ellises", "remote_access": "tailscale"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["display_name"], "The Ellises");
    assert_eq!(r.body["remote_access"], "tailscale");
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({"remote_access": "carrier-pigeon"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({"remote_access": "relay"})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "the front door needs settings first"
    );
    let fp = "a".repeat(64);
    let r = hub
        .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(json!({"remote_access": "relay", "front_door": {"relay": "front.example:7835", "name": "www", "fingerprint": fp}})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "reserved name");
    let r = hub
        .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(json!({"remote_access": "relay", "front_door": {"relay": "front.example:7835", "name": "ellis"}})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "fingerprint required");
    let r = hub
        .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(json!({"remote_access": "relay", "front_door": {"relay": "front.example:7835", "name": "ellis", "fingerprint": fp}})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["front_door"]["origin"],
        "https://ellis.front.example"
    );
    assert_eq!(r.body["front_door"]["fingerprint"], fp);
    assert_eq!(
        r.body["front_door"]["status"]["state"], "off",
        "until the hub restarts"
    );

    hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(costco()))
        .await;
    let r = hub
        .call("GET", "/v1/homestead/stats", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["collections"]["receipts"], 1);
    assert_eq!(r.body["collections"]["people"], 1);
    let member = hub.person(&admin, "maya", "member").await;
    let r = hub
        .call("GET", "/v1/homestead/stats", Some(&member), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&member),
            &[],
            Some(json!({"display_name": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

async fn page_token(hub: &TestHub, app: &str, session: &str) -> String {
    let req = Request::builder()
        .uri(format!(
            "/v1/apps/{app}:authorizePage?return_to=/index.html"
        ))
        .header("cookie", format!("hs_session={session}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    fragment_token(res.headers()["location"].to_str().unwrap())
}

#[tokio::test]
async fn apps_get_tasks_state_and_page_runs() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["tasks"]).await;
    let handler = r#"
        function run(event) {
          const n = (homestead.state.get().runs || 0) + 1;
          homestead.state.update({ runs: n });
          const { results } = homestead.records.list("tasks", { filter: 'done == false', order_by: "title" });
          return { runs: n, open: results.map((t) => t.title), person: event.person || null };
        }
    "#;
    let preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(bundle(
                "chores",
                "1.0.0",
                json!({"permissions": ["tasks:extend", "blobs:read"], "pages": {"entry": "index.html"},
                       "handlers": [{"id": "open", "file": "open.js", "from_pages": true}]}),
                &[("open.js", handler), ("index.html", "<h1>Chores</h1>")],
            )),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    let summary: Vec<&str> = preview.body["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        summary,
        [
            "Read tasks and add notes of its own to them",
            "Read files",
            "Keep its own fields on records (chores)",
            "Let people run \"open\" from its pages",
        ]
    );
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["tasks:extend", "blobs:read"], "pages": {"entry": "index.html"},
                   "handlers": [{"id": "open", "file": "open.js", "from_pages": true}]}),
            &[("open.js", handler), ("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // Tasks are a core type.
    for (id, title, owner) in [
        ("milk", "Milk", "household"),
        ("call", "Call the bank", "household"),
    ] {
        hub.call(
            "POST",
            &format!("/v1/tasks?id={id}"),
            Some(&admin),
            &[],
            Some(json!({"title": title, "list": "Groceries", "done": false, "owner": owner})),
        )
        .await;
    }
    let maya = hub.person(&admin, "maya", "member").await;

    // `extend` lets an app add its own fields, nothing more.
    let app = hub
        .call(
            "POST",
            "/v1/apps/chores:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await;
    let app = app.body["token"].as_str().unwrap().to_string();
    let r = hub
        .call(
            "PATCH",
            "/v1/tasks/milk",
            Some(&app),
            &[],
            Some(json!({"ext": {"chores": {"points": 2}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call(
            "PATCH",
            "/v1/tasks/milk",
            Some(&app),
            &[],
            Some(json!({"done": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = hub
        .call(
            "POST",
            "/v1/tasks",
            Some(&app),
            &[],
            Some(json!({"title": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // A page runs a from_pages handler for the person signed in.
    let page = page_token(&hub, "chores", &maya).await;
    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:runHandler",
            Some(&page),
            &[],
            Some(json!({"handler": "open"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["result"],
        json!({"runs": 1, "open": ["Call the bank", "Milk"], "person": "people/maya"})
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:runHandler",
            Some(&maya),
            &[],
            Some(json!({"handler": "open"})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "members can't call it directly"
    );

    // State is shared between pages and handlers.
    let r = hub
        .call("GET", "/v1/apps/chores/state", Some(&page), &[], None)
        .await;
    assert_eq!(r.body["values"], json!({"runs": 1}));
    let r = hub
        .call(
            "PATCH",
            "/v1/apps/chores/state",
            Some(&page),
            &[],
            Some(json!({"values": {"theme": "green"}})),
        )
        .await;
    assert_eq!(r.body["values"], json!({"runs": 1, "theme": "green"}));
    let r = hub
        .call("GET", "/v1/apps/chores/state", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Without a page, the app sees the same household tasks.
    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "open"})),
        )
        .await;
    assert_eq!(r.body["result"]["open"], json!(["Call the bank", "Milk"]));
}

#[tokio::test]
async fn failing_triggers_retry_once() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    install(
        &hub,
        &admin,
        bundle(
            "flaky",
            "1.0.0",
            json!({"permissions": ["receipts:read"], "extensions": [],
                   "handlers": [{"id": "boom", "file": "boom.js", "triggers": [{"collection": "receipts", "on": ["create"]}]}]}),
            &[("boom.js", "function run(event) { throw new Error('the tax API is down'); }")],
        ),
    )
    .await;
    hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(costco()))
        .await;
    let mut runs = Vec::new();
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = hub
            .call("GET", "/v1/apps/flaky/runs", Some(&admin), &[], None)
            .await;
        runs = r.body["results"].as_array().cloned().unwrap_or_default();
        if runs.len() >= 2 {
            break;
        }
    }
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs.iter().all(|r| r["status"] == "failed"), "{runs:?}");
    assert!(
        runs[0]["error"]
            .as_str()
            .unwrap_or("")
            .contains("the tax API is down"),
        "{runs:?}"
    );
}

#[tokio::test]
async fn the_console_is_served_at_the_root_but_not_on_app_origins() {
    let (hub, admin) = TestHub::set_up().await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["tasks:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    for (host, path, want) in [
        ("localhost:8787", "/", "<title>Your Homestead</title>"),
        ("localhost:8787", "/console/app.js", "Your Homestead"),
        ("chores.apps.localhost:8787", "/", "<h1>Chores</h1>"),
    ] {
        let req = Request::builder()
            .uri(path)
            .header("host", host)
            .body(Body::empty())
            .unwrap();
        let res = raw(&hub, req).await;
        assert_eq!(res.status(), StatusCode::OK, "{host}{path}");
        if host == "localhost:8787" {
            let csp = res.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .to_string();
            assert!(csp.contains("script-src 'self'"), "{csp}");
        }
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert!(
            String::from_utf8_lossy(&body).contains(want),
            "{host}{path}"
        );
    }
    let req = Request::builder()
        .uri("/console/nope.js")
        .header("host", "localhost:8787")
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_steward_reviews_installs_and_proposes_merges() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts", "places", "events"]).await;

    // Install reviews.
    let tagger = bundle(
        "tagger",
        "1.0.0",
        json!({"permissions": ["receipts:write"], "handlers": [{"id": "tag", "file": "tag.js"}]}),
        &[("tag.js", "function run(e) { homestead.records.update(e.path, { ext: { tagger: { big: true } } }); }")],
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(tagger.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["review"][0]["level"], "warning");
    assert!(
        r.body["review"][0]["message"]
            .as_str()
            .unwrap()
            .contains("receipts:extend"),
        "{}",
        r.body
    );
    install(&hub, &admin, tagger).await;
    // Another app can't claim the same fields.
    let copycat = bundle(
        "copycat",
        "1.0.0",
        json!({"permissions": ["receipts:read"], "extensions": ["tagger"]}),
        &[],
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(copycat),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // Duplicates.
    let mut second = costco();
    second["tax"] = json!({"amount": 12.5, "currency_code": "USD"});
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    hub.call(
        "POST",
        "/v1/receipts?id=r2",
        Some(&admin),
        &[],
        Some(second),
    )
    .await;
    for id in ["p1", "p2"] {
        hub.call(
            "POST",
            &format!("/v1/places?id={id}"),
            Some(&admin),
            &[],
            Some(json!({"display_name": "Riverside field"})),
        )
        .await;
    }
    hub.call(
        "POST",
        "/v1/events?id=e1",
        Some(&admin),
        &[],
        Some(
            json!({"title": "Soccer", "start_time": "2026-11-20T17:00:00Z", "place": "places/p2"}),
        ),
    )
    .await;

    let member = hub.person(&admin, "maya", "member").await;
    let r = hub
        .call("POST", "/v1/homestead:runSteward", Some(&member), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("POST", "/v1/homestead:runSteward", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["proposed"].as_array().unwrap().len(),
        2,
        "{}",
        r.body
    );
    let r = hub
        .call("POST", "/v1/homestead:runSteward", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.body["proposed"].as_array().unwrap().len(),
        0,
        "never the same pair twice"
    );

    let r = hub
        .call("GET", "/v1/proposals?state=open", Some(&admin), &[], None)
        .await;
    let proposals = r.body["results"].as_array().unwrap().clone();
    assert!(proposals.iter().all(|p| p["proposer"] == "steward"));
    let place = proposals
        .iter()
        .find(|p| p["title"].as_str().unwrap().contains("place"))
        .unwrap();
    let id = place["id"].as_str().unwrap();
    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:approve"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["state"], "applied", "{}", r.body);
    let r = hub
        .call("GET", "/v1/events/e1", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["place"], "places/p1");
    let r = hub
        .call("GET", "/v1/places/p2", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body["delete_time"].is_string(),
        "soft-deleted, so it can come back"
    );
    let r = hub
        .call(
            "POST",
            &format!("/v1/proposals/{id}:revert"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["state"], "reverted", "{}", r.body);
    let r = hub
        .call("GET", "/v1/events/e1", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["place"], "places/p2");

    // Where its model runs.
    let r = hub
        .call(
            "GET",
            "/v1/homestead/steward-settings",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["enabled"], true);
    assert_eq!(r.body["model"]["where"], "off");
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead/steward-settings",
            Some(&admin),
            &[],
            Some(json!({"model": {"where": "anthropic", "api_key": "sk-test"}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["model"]["api_key_set"], true);
    assert!(r.body["model"].get("api_key").is_none(), "write-only");
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead/steward-settings",
            Some(&admin),
            &[],
            Some(json!({"model": {"where": "this-computer", "url": "https://elsewhere.example"}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead/steward-settings",
            Some(&admin),
            &[],
            Some(json!({"model": {"where": "the-cloud"}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn recovery_keys_backups_and_moving_to_a_new_computer() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let member = hub.person(&admin, "maya", "member").await;

    let r = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::PRECONDITION_FAILED,
        "a backup needs a recovery key: {}",
        r.body
    );
    let r = hub
        .call(
            "POST",
            "/v1/homestead:createRecoveryKey",
            Some(&member),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/homestead:createRecoveryKey",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let key = r.body["recovery_key"].as_str().unwrap().to_string();

    // Lost every device: the recovery key signs the admin back in.
    let r = hub
        .call(
            "POST",
            "/v1/sessions:recover",
            None,
            &[],
            Some(json!({"recovery_key": "WRONG-WRONG"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/sessions:recover",
            None,
            &[],
            Some(json!({"recovery_key": key.to_lowercase()})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let recovered = r.body["token"].as_str().unwrap().to_string();
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&recovered), &[], None)
        .await;
    assert_eq!(r.body["principal"], "people/alex");

    let r = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let name = r.body["name"].as_str().unwrap().to_string();
    let r = hub
        .call("GET", "/v1/backups", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"][0]["name"], name.as_str());
    let req = Request::builder()
        .uri(format!("/v1/backups/{name}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let backup = res.into_body().collect().await.unwrap().to_bytes();
    assert!(backup.starts_with(b"HSBK1\n"));
    let req = Request::builder()
        .uri("/v1/backups/..%2Fhome.db:download")
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::NOT_FOUND);

    // A new computer, not set up yet.
    let fresh = TestHub::new();
    let restore = |code: &str, key: &str| {
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restore")
            .header("x-setup-code", code)
            .header("x-recovery-key", key)
            .body(Body::from(backup.clone()))
            .unwrap()
    };
    assert_eq!(
        raw(&fresh, restore("nope", &key)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        raw(&fresh, restore(SETUP_CODE, "AAAA-BBBB")).await.status(),
        StatusCode::FORBIDDEN
    );
    let res = raw(&fresh, restore(SETUP_CODE, &key)).await;
    assert_eq!(res.status(), StatusCode::OK);
    // Everything came along, sign-ins included.
    let r = fresh
        .call("GET", "/v1/receipts/r1", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = fresh.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.body["setup_complete"], true);
    assert_eq!(
        raw(&fresh, restore(SETUP_CODE, &key)).await.status(),
        StatusCode::PRECONDITION_FAILED,
        "only once"
    );
}

#[tokio::test]
async fn native_apps_sync_from_the_change_feed() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts", "places"]).await;
    let app = hub.app(&admin, "phone", &["receipts:read"]).await;
    let start = hub.call("GET", "/v1/changes", Some(&app), &[], None).await;
    let cursor = start.body["next_cursor"].as_str().unwrap().to_string();

    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let mut mine = costco();
    mine["owner"] = "people/alex".into();
    hub.call("POST", "/v1/receipts?id=r2", Some(&admin), &[], Some(mine))
        .await;
    hub.call(
        "POST",
        "/v1/places?id=p1",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Home"})),
    )
    .await;

    let r = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor}"),
            Some(&app),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let results = r.body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "household receipts only: {}", r.body);
    assert_eq!(results[0]["op"], "upsert");
    assert_eq!(results[0]["path"], "receipts/r1");
    let cursor = r.body["next_cursor"].as_str().unwrap().to_string();

    // Deleted: the app should drop it.
    hub.call("DELETE", "/v1/receipts/r1", Some(&admin), &[], None)
        .await;
    let r = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor}"),
            Some(&app),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["op"], "remove", "{}", r.body);
    let cursor = r.body["next_cursor"].as_str().unwrap().to_string();

    // Waiting picks up a change made meanwhile.
    let h2 = TestHub(hub.0.clone());
    let a2 = admin.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        h2.call("POST", "/v1/receipts?id=r3", Some(&a2), &[], Some(costco()))
            .await;
    });
    let r = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor}&wait=5"),
            Some(&app),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["path"], "receipts/r3", "{}", r.body);

    // The access log shows what the app read.
    let r = hub
        .call("GET", "/v1/access-log", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    hub.call("GET", "/v1/receipts", Some(&app), &[], None).await;
    let r = hub
        .call(
            "GET",
            "/v1/access-log?principal=apps/phone",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["collection"], "receipts", "{}", r.body);
    assert_eq!(r.body["results"][0]["reads"], 1);
}

#[tokio::test]
async fn behind_cloudflare_apps_use_flat_names() {
    let hub = TestHub::with("https://ellis.example.com", true);
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[],
            Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})))
        .await;
    let admin = r.body["token"].as_str().unwrap().to_string();
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["tasks:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    let get = |host: &str, path: &str| {
        Request::builder()
            .uri(path)
            .header("host", host)
            .body(Body::empty())
            .unwrap()
    };
    let res = raw(&hub, get("chores--ellis.example.com", "/index.html")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&body).contains("Chores"));

    // Sign-in sends the page back to its flat origin.
    let session = hub
        .call(
            "POST",
            "/v1/apps/chores:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(session.status, StatusCode::OK);
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("host", "ellis.example.com")
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    let location = res
        .headers()
        .get("location")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    assert!(
        location.starts_with("https://chores--ellis.example.com/index.html#"),
        "{location}"
    );

    // Sandboxes hand out flat preview names too.
    let r = hub
        .call("POST", "/v1/sandboxes", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sid = r.body["id"].as_str().unwrap();
    assert_eq!(
        r.body["preview_origin"],
        format!("https://<app>--{sid}--ellis.example.com")
    );
}

/// A bundle from one of the example apps in `examples/`.
fn example(name: &str) -> Value {
    use base64::Engine;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name);
    let mut files = serde_json::Map::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                files.insert(
                    rel,
                    base64::engine::general_purpose::STANDARD
                        .encode(std::fs::read(&p).unwrap())
                        .into(),
                );
            }
        }
    }
    json!({"files": files})
}

#[tokio::test]
async fn the_example_apps_install_and_work_on_sample_data() {
    let (hub, admin) = TestHub::set_up().await;

    // A brand-new Homestead starts with only the built-in `people` primitive.
    let initial_types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(initial_types.status, StatusCode::OK, "{}", initial_types.body);
    let initial_names: Vec<&str> = initial_types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(initial_names, vec!["people"]);

    // Both starter apps declare their own schemas and pass steward review
    // cleanly with zero warnings on a fresh Homestead.
    for name in ["grocery-list", "receipt-tagger"] {
        let r = hub
            .call(
                "POST",
                "/v1/apps:previewInstall",
                Some(&admin),
                &[],
                Some(example(name)),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{name}: {}", r.body);
        let warnings: Vec<&Value> = r.body["review"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["level"] == "warning")
            .collect();
        assert!(
            warnings.is_empty(),
            "{name} should pass the steward's review: {warnings:?}"
        );
        let r = hub
            .call(
                "POST",
                "/v1/apps:install",
                Some(&admin),
                &[],
                Some(example(name)),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{name}: {}", r.body);
    }

    // Installing the starter apps dynamically created all of their collections.
    let after_types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(after_types.status, StatusCode::OK, "{}", after_types.body);
    let type_names: Vec<&str> = after_types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in ["people", "grocery_items", "receipts"] {
        assert!(
            type_names.contains(&expected),
            "expected dynamically registered collection {expected}, got {type_names:?}"
        );
    }

    // Admin app detail exposes declared collections & schema_version, and
    // bindings list exposes active collection connections.
    let app_detail = hub
        .call("GET", "/v1/apps/grocery-list", Some(&admin), &[], None)
        .await;
    assert_eq!(app_detail.status, StatusCode::OK, "{}", app_detail.body);
    assert_eq!(app_detail.body["schema_version"], 1);
    assert_eq!(app_detail.body["collections"][0]["name"], "grocery_items");
    let bindings = hub
        .call(
            "GET",
            "/v1/bindings?app=grocery-list",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(bindings.status, StatusCode::OK, "{}", bindings.body);
    assert_eq!(
        bindings.body["results"][0]["target_collection"],
        "grocery_items"
    );

    // Create a sandbox copying the installed apps and seeding sample data into
    // their dynamically created collections.
    let r = hub
        .call("POST", "/v1/sandboxes", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sid = r.body["id"].as_str().unwrap().to_string();
    let sb = r.body["token"].as_str().unwrap().to_string();
    let base = format!("/sandboxes/{sid}/v1");

    // Receipt Tagger tags new receipts, and can tag them all again.
    let r = hub
        .call(
            "POST",
            &format!("{base}/receipts?id=rnew"),
            Some(&sb),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut category = Value::Null;
    for _ in 0..60 {
        let r = hub
            .call(
                "GET",
                &format!("{base}/receipts/rnew"),
                Some(&sb),
                &[],
                None,
            )
            .await;
        category = r.body["ext"]["receipt_tagger"]["category"].clone();
        if !category.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(category, "groceries");
    let r = hub
        .call(
            "POST",
            &format!("{base}/apps/receipt-tagger:runHandler"),
            Some(&sb),
            &[],
            Some(json!({"handler": "retag"})),
        )
        .await;
    assert_eq!(r.body["status"], "succeeded", "{}", r.body);
    assert!(r.body["result"]["changed"].as_u64().unwrap() > 0);

    // Grocery List's page is served (using /_homestead/ui.css), and its
    // grocery_items records flow through CRUD and the /v1/changes live feed.
    let req = Request::builder()
        .uri("/index.html")
        .header("host", format!("grocery-list--{sid}.apps.localhost:8787"))
        .body(Body::empty())
        .unwrap();
    let page_res = raw(&hub, req).await;
    assert_eq!(page_res.status(), StatusCode::OK);
    let page_html = String::from_utf8(
        axum::body::to_bytes(page_res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(page_html.contains("/_homestead/ui.css"));

    let cursor_before = hub
        .call("GET", &format!("{base}/changes"), Some(&sb), &[], None)
        .await
        .body["next_cursor"]
        .as_str()
        .unwrap()
        .to_string();
    let created = hub
        .call(
            "POST",
            &format!("{base}/grocery_items"),
            Some(&sb),
            &[],
            Some(json!({"item": "Oat milk", "aisle": "Dairy", "quantity": "1 carton", "checked": false})),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let feed = hub
        .call(
            "GET",
            &format!("{base}/changes?since={cursor_before}"),
            Some(&sb),
            &[],
            None,
        )
        .await;
    assert_eq!(feed.status, StatusCode::OK, "{}", feed.body);
    assert!(
        feed.body["results"].as_array().unwrap().iter().any(|c| {
            c["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("grocery_items/"))
                && c["record"]["item"] == "Oat milk"
        }),
        "expected grocery_items change in feed: {}",
        feed.body
    );
}

#[tokio::test]
async fn agents_get_the_guide_examples_resources_and_prompts() {
    let (hub, admin) = TestHub::set_up().await;
    let agent = hub
        .app(
            &admin,
            "claude",
            &["schema:read", "sandboxes:write", "proposals:write"],
        )
        .await;

    let init = mcp(
        &hub,
        &agent,
        "initialize",
        json!({"protocolVersion": "2025-06-18"}),
    )
    .await;
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("read_docs") && instructions.contains("get_example"),
        "{instructions}"
    );
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    let (err, guide) = tool(&hub, &agent, "read_docs", json!({})).await;
    assert!(!err);
    assert!(guide.as_str().unwrap().contains("Before you propose"));
    let (_, reference) = tool(&hub, &agent, "read_docs", json!({"topic": "reference"})).await;
    assert!(reference.as_str().unwrap().contains("## Manifest"));

    let (_, list) = tool(&hub, &agent, "get_example", json!({})).await;
    assert_eq!(
        list["examples"],
        json!([
            "documents",
            "grocery-list",
            "people",
            "receipt-tagger",
            "receipts",
            "recipes"
        ])
    );
    let (_, ex) = tool(
        &hub,
        &agent,
        "get_example",
        json!({"name": "receipt-tagger"}),
    )
    .await;
    assert!(ex["files"]["manifest.json"]
        .as_str()
        .unwrap()
        .contains("\"receipt-tagger\""));
    assert!(ex["files"]["handlers/tag.js"].is_string());

    let res = mcp(&hub, &agent, "resources/list", json!({})).await;
    let uris: Vec<&str> = res["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&"homestead://docs/guide"));
    assert!(uris.contains(&"homestead://examples/receipt-tagger/handlers/tag.js"));
    let read = mcp(
        &hub,
        &agent,
        "resources/read",
        json!({"uri": "homestead://examples/receipt-tagger/handlers/tag.js"}),
    )
    .await;
    assert!(read["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("receipt_tagger"));
    let missing = mcp(
        &hub,
        &agent,
        "resources/read",
        json!({"uri": "homestead://examples/../../etc/passwd"}),
    )
    .await;
    assert!(missing["error"].is_object());

    let prompts = mcp(&hub, &agent, "prompts/list", json!({})).await;
    assert_eq!(prompts["result"]["prompts"][0]["name"], "build_app");
    let p = mcp(
        &hub,
        &agent,
        "prompts/get",
        json!({"name": "build_app", "arguments": {"idea": "a chore chart"}}),
    )
    .await;
    assert!(p["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("a chore chart"));
}

#[test]
fn the_built_in_examples_match_the_examples_folder() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut on_disk = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                on_disk.push(
                    p.strip_prefix(&root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    on_disk.sort();
    let mut built_in: Vec<String> = homestead_hub::examples::EXAMPLES
        .iter()
        .map(|(a, p, _)| format!("{a}/{p}"))
        .collect();
    built_in.sort();
    assert_eq!(
        built_in, on_disk,
        "regenerate crates/hub/src/examples.rs after changing examples/"
    );
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| {
            let enc: String = v
                .bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                        (b as char).to_string()
                    }
                    _ => format!("%{b:02X}"),
                })
                .collect();
            format!("{k}={enc}")
        })
        .collect::<Vec<_>>()
        .join("&")
}

async fn post_form(hub: &TestHub, path: &str, body: String) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let res = raw(hub, req).await;
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn agents_connect_by_signing_in_with_oauth() {
    use base64::Engine;
    use sha2::Digest;
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let maya = hub.person(&admin, "maya", "member").await;
    let june = hub.person(&admin, "june", "guest").await;
    let get = |path: &str, host: &str| {
        Request::builder()
            .uri(path)
            .header("host", host)
            .body(Body::empty())
            .unwrap()
    };

    // An MCP client with no token is told where to sign in.
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", "localhost:8787")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        ))
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let challenge = res.headers()["www-authenticate"]
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(
        challenge,
        "Bearer resource_metadata=\"http://localhost:8787/.well-known/oauth-protected-resource/mcp\", scope=\"build\""
    );

    let res = raw(
        &hub,
        get(
            "/.well-known/oauth-protected-resource/mcp",
            "localhost:8787",
        ),
    )
    .await;
    let prm: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(prm["resource"], "http://localhost:8787/mcp");
    assert_eq!(
        prm["authorization_servers"],
        json!(["http://localhost:8787"])
    );
    let res = raw(
        &hub,
        get("/.well-known/oauth-authorization-server", "localhost:8787"),
    )
    .await;
    let asm: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(asm["issuer"], "http://localhost:8787");
    assert_eq!(asm["code_challenge_methods_supported"], json!(["S256"]));

    // Registration refuses redirects that aren't this computer or HTTPS.
    let r = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({"client_name": "Evil", "redirect_uris": ["http://evil.example/cb"]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let redirect = "http://127.0.0.1:43123/callback";
    let r = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({"client_name": "Claude Code", "redirect_uris": [redirect]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let client = r.body["client_id"].as_str().unwrap().to_string();

    let verifier = "v".repeat(64);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let authorize = |client: &str, redirect: &str| {
        format!(
            "/oauth/authorize?response_type=code&client_id={client}&redirect_uri={}&code_challenge={challenge}&code_challenge_method=S256&state=xyz&scope=build&resource={}",
            redirect.replace(':', "%3A").replace('/', "%2F"),
            "http%3A%2F%2Flocalhost%3A8787%2Fmcp"
        )
    };
    // A mismatched redirect never gets sent anywhere.
    let res = raw(
        &hub,
        get(
            &authorize(&client, "http://127.0.0.1:1/other"),
            "localhost:8787",
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = raw(&hub, get(&authorize(&client, redirect), "localhost:8787")).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    let request = location
        .strip_prefix("http://localhost:8787/#/authorize/")
        .unwrap()
        .to_string();

    // The approval page: guests can't, members can.
    let r = hub
        .call(
            "GET",
            &format!("/v1/oauth-requests/{request}"),
            Some(&maya),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["client_name"], "Claude Code");
    assert_eq!(r.body["redirect_host"], "this computer");
    let r = hub
        .call(
            "POST",
            &format!("/v1/oauth-requests/{request}:approve"),
            Some(&june),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            &format!("/v1/oauth-requests/{request}:approve"),
            Some(&maya),
            &[],
            Some(json!({"read": ["receipts"], "read_seconds": 3600})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let back = r.body["redirect_uri"].as_str().unwrap().to_string();
    assert!(back.starts_with(&format!("{redirect}?code=hsc_")), "{back}");
    assert!(
        back.contains("&iss=http%3A%2F%2Flocalhost%3A8787") && back.ends_with("&state=xyz"),
        "{back}"
    );
    let code = back
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();

    let (status, tokens) = post_form(
        &hub,
        "/oauth/token",
        form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &client),
            ("redirect_uri", redirect),
            ("code_verifier", &verifier),
            ("resource", "http://localhost:8787/mcp"),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["expires_in"], 3600);
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_string();

    // It builds, and for now it may read household receipts, nothing else.
    let (err, _) = tool(&hub, &access, "describe_homestead", json!({})).await;
    assert!(!err);
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let r = hub
        .call("GET", "/v1/receipts", Some(&access), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call("GET", "/v1/events", Some(&access), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&access),
            &[],
            Some(example("grocery-list")),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "agents only propose");

    // Refreshing rotates the refresh token; the old one ends the connection.
    let (status, again) = post_form(
        &hub,
        "/oauth/token",
        form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_ne!(again["refresh_token"], tokens["refresh_token"]);

    // Maya sees her agent; an admin sees everyone's and can disconnect it.
    let r = hub
        .call("GET", "/v1/agent-connections", Some(&maya), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1, "{}", r.body);
    assert_eq!(r.body["results"][0]["client_name"], "Claude Code");
    let path = r.body["results"][0]["path"].as_str().unwrap().to_string();
    let r = hub
        .call("DELETE", &format!("/v1/{path}"), Some(&june), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("DELETE", &format!("/v1/{path}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let new_access = again["access_token"].as_str().unwrap();
    let r = hub
        .call("GET", "/v1/receipts", Some(new_access), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let (status, _) = post_form(
        &hub,
        "/oauth/token",
        form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", again["refresh_token"].as_str().unwrap()),
            ("client_id", &client),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Through the front door, addresses are the Homestead's own.
    let res = raw(
        &hub,
        get(
            "/.well-known/oauth-authorization-server",
            "ellis.example.com",
        ),
    )
    .await;
    let asm: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(asm["issuer"], ORIGIN);
}

/// Serves an app's description, as its publisher would.
async fn publish_app(permissions: Value) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/homestead.json", listener.local_addr().unwrap());
    let doc = json!({
        "client_id": url, "client_name": "Chorely", "client_uri": "https://chorely.example",
        "redirect_uris": ["app.chorely:/oauth"],
        "homestead": {"permissions": permissions, "extensions": ["chorely"]},
    });
    let app = axum::Router::new().route(
        "/homestead.json",
        axum::routing::get(move || async move { axum::Json(doc) }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

/// Connects an app as someone, through the approval page; returns what the
/// page showed, and the tokens.
async fn connect_app(
    hub: &TestHub,
    client: &str,
    redirect: &str,
    scope: &str,
    who: &str,
) -> (Value, Value) {
    use base64::Engine;
    use sha2::Digest;
    let verifier = "w".repeat(50);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let q = form(&[
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", redirect),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", "s1"),
        ("scope", scope),
    ]);
    let req = Request::builder()
        .uri(format!("/oauth/authorize?{q}"))
        .header("host", "ellis.example.com")
        .body(Body::empty())
        .unwrap();
    let res = raw(hub, req).await;
    let status = res.status();
    let location = res
        .headers()
        .get("location")
        .map(|l| l.to_str().unwrap().to_string());
    assert_eq!(
        status,
        StatusCode::FOUND,
        "{:?}",
        res.into_body().collect().await.unwrap().to_bytes()
    );
    let location = location.unwrap();
    let id = location.rsplit('/').next().unwrap().to_string();
    let request = hub
        .call(
            "GET",
            &format!("/v1/oauth-requests/{id}"),
            Some(who),
            &[],
            None,
        )
        .await
        .body;
    let r = hub
        .call(
            "POST",
            &format!("/v1/oauth-requests/{id}:approve"),
            Some(who),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let back = r.body["redirect_uri"].as_str().unwrap().to_string();
    assert!(back.starts_with(&format!("{redirect}?code=")), "{back}");
    let code = back
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();
    let (status, tokens) = post_form(
        hub,
        "/oauth/token",
        form(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", client),
            ("redirect_uri", redirect),
            ("code_verifier", &verifier),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    (request, tokens)
}

#[tokio::test]
async fn phone_apps_connect_and_an_admin_allows_each_app_once() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["tasks"]).await;
    let maya = hub.person(&admin, "maya", "member").await;
    let sam = hub.person(&admin, "sam", "member").await;
    let client = publish_app(json!(["tasks:write"])).await;
    hub.call(
        "POST",
        "/v1/tasks?id=milk",
        Some(&admin),
        &[],
        Some(json!({"title": "Milk"})),
    )
    .await;

    // Maya connects first: she sees who it is and what it wants.
    let (request, tokens) =
        connect_app(&hub, &client, "app.chorely:/oauth", "tasks:write", &maya).await;
    assert_eq!(request["kind"], "app");
    assert_eq!(request["verified"], true);
    assert_eq!(request["publisher"], client.split('/').nth(2).unwrap());
    assert_eq!(request["redirect_host"], "the Chorely app");
    assert_eq!(request["household"], "new");
    assert_eq!(request["permissions"][0], "Read and change tasks");
    let mayas = tokens["access_token"].as_str().unwrap().to_string();

    // Until an admin allows it, it's connected but reaches nothing.
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&mayas), &[], None)
        .await;
    assert_eq!(r.body["acting_for"], "people/maya");
    assert_eq!(
        r.body["household_approval"]["state"], "pending",
        "{}",
        r.body
    );
    let r = hub.call("GET", "/v1/tasks", Some(&mayas), &[], None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/agent-connections", Some(&maya), &[], None)
        .await;
    assert_eq!(r.body["results"][0]["access"], "waiting", "{}", r.body);

    // The admin allows it; Maya's token works at once.
    let r = hub
        .call("GET", "/v1/app-approvals", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/app-approvals", Some(&admin), &[], None)
        .await;
    let key = r.body["results"][0]["app_key"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(key.starts_with("app-127-0-0-1"), "{key}");
    let r = hub
        .call(
            "POST",
            &format!("/v1/app-approvals/{key}:approve"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub.call("GET", "/v1/tasks", Some(&mayas), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call(
            "POST",
            "/v1/tasks?id=dishes",
            Some(&mayas),
            &[],
            Some(json!({"title": "Dishes", "ext": {"chorely": {"points": 3}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call(
            "PATCH",
            "/v1/tasks/dishes",
            Some(&mayas),
            &[],
            Some(json!({"ext": {"other": {"x": 1}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "only its own fields");
    let r = hub
        .call(
            "POST",
            "/v1/people",
            Some(&mayas),
            &[],
            Some(json!({"display_name": "X", "role": "admin"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Sam connects later without waiting for anyone.
    let (request, sams) =
        connect_app(&hub, &client, "app.chorely:/oauth", "tasks:write", &sam).await;
    assert_eq!(request["household"], "ready");
    let sams = sams["access_token"].as_str().unwrap().to_string();
    let r = hub.call("GET", "/v1/tasks", Some(&sams), &[], None).await;
    assert_eq!(r.status, StatusCode::OK);

    // It can't ask for more than it publishes.
    let q = form(&[
        ("response_type", "code"),
        ("client_id", &client),
        ("redirect_uri", "app.chorely:/oauth"),
        ("code_challenge", &"c".repeat(43)),
        ("code_challenge_method", "S256"),
        ("scope", "events:write"),
    ]);
    let res = raw(
        &hub,
        Request::builder()
            .uri(format!("/oauth/authorize?{q}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(res.headers()["location"]
        .to_str()
        .unwrap()
        .contains("error=invalid_scope"));

    // Maya disconnects her phone; Sam's keeps working.
    let r = hub
        .call("GET", "/v1/agent-connections", Some(&maya), &[], None)
        .await;
    let path = r.body["results"][0]["path"].as_str().unwrap().to_string();
    hub.call("DELETE", &format!("/v1/{path}"), Some(&maya), &[], None)
        .await;
    let r = hub.call("GET", "/v1/tasks", Some(&mayas), &[], None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = hub.call("GET", "/v1/tasks", Some(&sams), &[], None).await;
    assert_eq!(r.status, StatusCode::OK);

    // Removing the app stops everyone's, and the next connection asks again.
    let r = hub
        .call(
            "DELETE",
            &format!("/v1/apps/{key}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub.call("GET", "/v1/tasks", Some(&sams), &[], None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let (request, _) = connect_app(&hub, &client, "app.chorely:/oauth", "tasks:write", &sam).await;
    assert_eq!(request["household"], "new");

    // An app in development registers itself, and says so.
    let r = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(
                json!({"client_name": "Chorely dev", "redirect_uris": ["app.chorely.dev:/oauth"]}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let dev = r.body["client_id"].as_str().unwrap().to_string();
    let (request, _) =
        connect_app(&hub, &dev, "app.chorely.dev:/oauth", "tasks:read", &admin).await;
    assert_eq!(request["verified"], false);
    assert_eq!(request["household"], "new");
    let r = hub
        .call("GET", "/v1/app-approvals", Some(&admin), &[], None)
        .await;
    assert!(
        r.body["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["display_name"] == "Chorely dev" && a["state"] == "approved"),
        "admins allow as they connect: {}",
        r.body
    );
}

#[tokio::test]
async fn invites_include_qr_svg_and_starter_apps_install_in_one_click() {
    let (hub, admin) = TestHub::set_up().await;
    let _ = hub.person(&admin, "june", "member").await;

    // Invites return a scannable QR SVG directly.
    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        r.body["qr_svg"].as_str().unwrap_or("").contains("<svg"),
        "{}",
        r.body
    );
    assert_eq!(r.body["phones_can_reach"], false);

    // Built-in starter apps can be listed and installed in one click.
    let r = hub
        .call("GET", "/v1/examples", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let examples = r.body["results"].as_array().unwrap();
    assert!(examples.len() >= 2);
    assert!(examples
        .iter()
        .any(|e| e["id"] == "grocery-list" && e["installed"] == false));

    let r = hub
        .call(
            "POST",
            "/v1/apps:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "grocery-list"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["id"], "grocery-list");

    let r = hub
        .call("GET", "/v1/examples", Some(&admin), &[], None)
        .await;
    assert!(r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["id"] == "grocery-list" && e["installed"] == true));
}

#[tokio::test]
async fn members_discover_installed_apps_and_urls_respect_flat_hosts() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;
    let june = hub.person(&admin, "june", "guest").await;

    // 1. Page app with description.
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "description": "Weekly household chores",
                "permissions": ["receipts:read"],
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // 2. Headless (handler-only) app without pages.
    install(
        &hub,
        &admin,
        bundle(
            "worker",
            "1.0.0",
            json!({
                "display_name": "Background Worker",
                "permissions": ["receipts:read"],
                "handlers": [{"id": "run", "file": "run.js"}],
            }),
            &[("run.js", "function run() { return {}; }")],
        ),
    )
    .await;

    // 3. Token-only app.
    hub.call(
        "POST",
        "/v1/apps?id=script",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Backup Script", "scopes": ["receipts:read"]})),
    )
    .await;

    // Admins see every app with hub-computed launch metadata.
    let r = hub.call("GET", "/v1/apps", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let results = r.body["results"].as_array().unwrap();
    let chores = results.iter().find(|a| a["id"] == "chores").unwrap();
    assert_eq!(chores["has_pages"], true);
    assert_eq!(chores["url"], "http://chores.apps.localhost:8787/");
    assert_eq!(chores["description"], "Weekly household chores");
    let worker = results.iter().find(|a| a["id"] == "worker").unwrap();
    assert_eq!(worker["has_pages"], false);
    assert!(worker.get("url").is_none());
    let script = results.iter().find(|a| a["id"] == "script").unwrap();
    assert_eq!(script["has_pages"], false);
    assert!(script.get("url").is_none());

    // Single-app GET for admins includes the same launch metadata.
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["has_pages"], true);
    assert_eq!(r.body["url"], "http://chores.apps.localhost:8787/");
    assert_eq!(r.body["description"], "Weekly household chores");

    // Members see installed apps with pages (and no admin-only fields).
    let r = hub.call("GET", "/v1/apps", Some(&maya), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let member_apps = r.body["results"].as_array().unwrap();
    assert_eq!(member_apps.len(), 1, "{}", r.body);
    assert_eq!(member_apps[0]["id"], "chores");
    assert_eq!(member_apps[0]["display_name"], "Chores");
    assert_eq!(member_apps[0]["description"], "Weekly household chores");
    assert_eq!(member_apps[0]["has_pages"], true);
    assert_eq!(member_apps[0]["url"], "http://chores.apps.localhost:8787/");
    assert!(member_apps[0].get("scopes").is_none());

    // Admin detail routes remain admin-only; guests cannot list apps.
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub.call("GET", "/v1/apps", Some(&june), &[], None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Flat app hosts (Cloudflare / shared relay style) compute `--` URLs.
    let flat_hub = TestHub::with("https://ellis.example.com", true);
    let r = flat_hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": SETUP_CODE,
                "homestead_name": "Ellis Homestead",
                "admin_id": "alex",
                "display_name": "Alex",
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let flat_admin = r.body["token"].as_str().unwrap().to_string();
    install(
        &flat_hub,
        &flat_admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    let r = flat_hub
        .call("GET", "/v1/apps/chores", Some(&flat_admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["url"], "https://chores--ellis.example.com/");
}

#[tokio::test]
async fn guests_and_members_discover_their_active_shares_only() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;
    let june = hub.person(&admin, "june", "guest").await;

    // sessions/current includes display_name for greeting people in the console.
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&june), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["display_name"], "june");

    let handler = r#"
        function run(event) {
          const s1 = homestead.surfaces.publish("weekly", {
            people: ["people/june", "people/maya"],
            data: { secret: "family-photos" },
          });
          const s2 = homestead.surfaces.publish("weekly", {
            people: ["people/maya"],
            data: { secret: "maya-only" },
          });
          const s3 = homestead.surfaces.publish("weekly", {
            people: ["people/june"],
            data: { secret: "to-revoke" },
          });
          return { s1: s1.id, s2: s2.id, s3: s3.id };
        }
    "#;
    install(
        &hub,
        &admin,
        bundle(
            "digest",
            "1.0.0",
            json!({
                "display_name": "Photo Digest",
                "handlers": [{"id": "pub", "file": "pub.js"}],
                "surfaces": [{"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}],
            }),
            &[("pub.js", handler), ("weekly.html", "<h1>Photos</h1>")],
        ),
    )
    .await;

    let run = hub
        .call(
            "POST",
            "/v1/apps/digest:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "pub"})),
        )
        .await;
    assert_eq!(run.status, StatusCode::OK, "{}", run.body);
    let s1 = run.body["result"]["s1"].as_str().unwrap().to_string();
    let s3 = run.body["result"]["s3"].as_str().unwrap().to_string();

    // Revoke s3 so June should no longer see it.
    let r = hub
        .call("DELETE", &format!("/v1/shares/{s3}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // Guest sees only her active share with display metadata, without other recipients or snapshot data.
    let r = hub.call("GET", "/v1/shares", Some(&june), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let june_shares = r.body["results"].as_array().unwrap();
    assert_eq!(june_shares.len(), 1, "{}", r.body);
    assert_eq!(june_shares[0]["id"], s1);
    assert_eq!(june_shares[0]["display_name"], "This week's photos");
    assert_eq!(june_shares[0]["app_display_name"], "Photo Digest");
    assert_eq!(
        june_shares[0]["open_link"],
        format!("{ORIGIN}/v1/shares/{s1}:open")
    );
    assert!(june_shares[0].get("people").is_none());
    assert!(june_shares[0].get("data").is_none());

    // Guest cannot query someone else's shares.
    let r = hub
        .call(
            "GET",
            "/v1/shares?person=people/maya",
            Some(&june),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Member sees both shares open to her.
    let r = hub.call("GET", "/v1/shares", Some(&maya), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn unauthenticated_app_and_share_links_redirect_to_signin() {
    let (hub, admin) = TestHub::set_up().await;
    let june = hub.person(&admin, "june", "guest").await;

    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // Unauthenticated browser hitting :authorizePage bounces to /#/signin?next=...
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html%3Fv%3D1")
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let loc = res.headers()["location"].to_str().unwrap();
    assert_eq!(
        loc,
        "/#/signin?next=%2Fv1%2Fapps%2Fchores%3AauthorizePage%3Freturn_to%3D%252Findex.html%253Fv%253D1"
    );

    // Unsafe return_to is still rejected before redirecting.
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=//evil.example")
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::BAD_REQUEST);

    // API clients asking for JSON still get 401.
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("accept", "application/json")
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::UNAUTHORIZED);

    // Guests cannot mint household app page tokens.
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("cookie", format!("hs_session={june}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::FORBIDDEN);

    // Unauthenticated browser hitting shares/{id}:open bounces to /#/signin?next=...
    let req = Request::builder()
        .uri("/v1/shares/sh123:open")
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        res.headers()["location"].to_str().unwrap(),
        "/#/signin?next=%2Fv1%2Fshares%2Fsh123%3Aopen"
    );

    // Claiming a general invite lands on the Homestead home page instead of a dead end.
    let req = Request::builder()
        .uri("/i/inv123")
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("location.href = (base || \"\") + \"/\""), "{body}");
}

#[tokio::test]
async fn usernameless_discoverable_passkey_sign_in_works() {
    let (hub, setup_token) = TestHub::set_up().await;
    let mut authenticator = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let origin = Url::parse(ORIGIN).unwrap();

    // Register Alex's passkey.
    let r = hub
        .call(
            "POST",
            "/v1/people/alex:startPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"display_name": "iPhone"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options: CreationChallengeResponse =
        serde_json::from_value(r.body["options"].clone()).unwrap();
    let user_handle = options.public_key.user.id.clone();
    let cred = authenticator
        .do_registration(origin.clone(), options)
        .unwrap();
    let cred_id = cred.id.clone();
    let r = hub
        .call(
            "POST",
            "/v1/people/alex:finishPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"ceremony_id": r.body["ceremony_id"], "credential": cred})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Start passkey sign-in WITHOUT providing a username / person field.
    let r = hub
        .call(
            "POST",
            "/v1/sessions:startPasskeySignIn",
            None,
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut options_json = r.body["options"].clone();
    let initial: RequestChallengeResponse = serde_json::from_value(options_json.clone()).unwrap();
    assert!(
        initial.public_key.allow_credentials.is_empty(),
        "discoverable sign-in must not require allowCredentials"
    );
    // SoftPasskey is a non-resident test mock: tell it which registered key
    // to sign the real discoverable challenge with, and include user_handle
    // just as a real browser/device passkey authenticator does.
    options_json["publicKey"]["allowCredentials"] = json!([{"type": "public-key", "id": cred_id}]);
    let options: RequestChallengeResponse = serde_json::from_value(options_json).unwrap();
    let mut assertion = authenticator.do_authentication(origin, options).unwrap();
    assertion.response.user_handle = Some(user_handle);
    let r = hub
        .call(
            "POST",
            "/v1/sessions:finishPasskeySignIn",
            None,
            &[],
            Some(json!({
                "ceremony_id": r.body["ceremony_id"],
                "credential": assertion,
                "device_name": "iPhone",
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let session = r.body["token"].as_str().unwrap().to_string();

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&session), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["principal"], "people/alex");
    assert_eq!(r.body["role"], "admin");
}

#[tokio::test]
async fn pwa_manifests_icons_and_service_worker_are_served_for_console_and_apps() {
    let (hub, admin) = TestHub::set_up().await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "description": "Weekly chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // Hub console PWA manifest, icon, and service worker.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/manifest.webmanifest")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let manifest: Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["name"], "Ellis Homestead");
    assert_eq!(manifest["display"], "standalone");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/icon.svg")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let icon = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(icon.contains("<svg") && icon.contains(">E<"), "{icon}");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/sw.js")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    // Installed app origin gets auto-generated PWA manifest, icon, and SDK home bar.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/manifest.webmanifest")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let app_manifest: Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(app_manifest["name"], "Chores");
    assert_eq!(app_manifest["description"], "Weekly chores");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/icon.svg")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let app_icon = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(app_icon.contains(">C<"), "{app_icon}");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/sdk.js")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let sdk = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(sdk.contains("homestead-nav-bar"));

    // App origins serve the platform-controlled offline service worker and apple-touch-icon fallback.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/sw.js")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("service-worker-allowed")
            .and_then(|v| v.to_str().ok()),
        Some("/")
    );
    let app_sw = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(app_sw.contains("homestead-app-shell-"));
    assert!(app_sw.contains("/v1/"));

    let res = raw(
        &hub,
        Request::builder()
            .uri("/apple-touch-icon.png")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
}

#[tokio::test]
async fn home_wifi_lan_mode_computes_mdns_urls_qr_codes_and_tailscale_is_admin_only() {
    let hub_inner = Hub::new(
        Store::open_in_memory().unwrap(),
        Config {
            origin: ORIGIN.into(),
            setup_code: Some(SETUP_CODE.into()),
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    hub_inner.set_lan_info(std::net::Ipv4Addr::new(192, 168, 1, 42), 8787);
    let hub = TestHub(homestead_hub::router(hub_inner));

    let r = hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": SETUP_CODE,
                "homestead_name": "Ellis Homestead",
                "admin_id": "alex",
                "display_name": "Alex",
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let admin = r.body["token"].as_str().unwrap().to_string();
    let maya = hub.person(&admin, "maya", "member").await;

    // GET /v1/homestead advertises Home Wi-Fi mDNS origin, direct LAN IP origin, and LAN IP.
    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["lan_origin"], "http://ellis-homestead.local:8787");
    assert_eq!(r.body["lan_ip_origin"], "http://192.168.1.42:8787");
    assert_eq!(r.body["lan_ip"], "192.168.1.42");

    // Invites and connectCode include scannable Home Wi-Fi QR codes (both .local and direct IP).
    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/maya"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        r.body["lan_invite_link"]
            .as_str()
            .unwrap_or("")
            .starts_with("http://ellis-homestead.local:8787/i/"),
        "{}",
        r.body
    );
    assert!(r.body["lan_qr_svg"].as_str().unwrap_or("").contains("<svg"));
    assert!(
        r.body["lan_ip_invite_link"]
            .as_str()
            .unwrap_or("")
            .starts_with("http://192.168.1.42:8787/i/"),
        "{}",
        r.body
    );
    assert!(r.body["lan_ip_qr_svg"]
        .as_str()
        .unwrap_or("")
        .contains("<svg"));

    let r = hub
        .call("GET", "/v1/homestead:connectCode", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["lan_url"], "http://ellis-homestead.local:8787");
    assert!(r.body["lan_svg"].as_str().unwrap_or("").contains("<svg"));
    assert_eq!(r.body["lan_ip_url"], "http://192.168.1.42:8787");
    assert!(r.body["lan_ip_svg"].as_str().unwrap_or("").contains("<svg"));

    // Over Home Wi-Fi `.local` host, apps get single-label flat mDNS origins.
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    let r = hub
        .call(
            "GET",
            "/v1/apps",
            Some(&maya),
            &[("host", "ellis-homestead.local:8787")],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["results"][0]["url"],
        "http://chores--ellis-homestead.local:8787/"
    );

    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("host", "ellis-homestead.local:8787")
        .header("cookie", format!("hs_session={maya}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert!(
        res.headers()["location"]
            .to_str()
            .unwrap()
            .starts_with("http://chores--ellis-homestead.local:8787/index.html#homestead_token="),
        "{:?}",
        res.headers()["location"]
    );

    // Tailscale status endpoint is admin-only.
    let r = hub
        .call("GET", "/v1/homestead/tailscale", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/homestead/tailscale", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.get("installed").and_then(Value::as_bool).is_some());
}

#[tokio::test]
async fn fresh_homestead_types_only_lists_people_and_admin_registers_custom_collection() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    // Fresh Homestead starts with ONLY `people` in /v1/types.
    let r = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let types = r.body["results"].as_array().unwrap();
    assert_eq!(types.len(), 1, "{types:?}");
    assert_eq!(types[0]["name"], "people");

    // Non-admin cannot register types.
    let recipe_spec = json!({
        "name": "recipes",
        "type_name": "recipe",
        "description": "Family recipes",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "author", "kind": "reference", "collection": "people"},
            {"name": "photo", "kind": "reference", "collection": "blobs"},
            {
                "name": "meta",
                "kind": "object",
                "fields": [
                    {"name": "cooked_time", "kind": "timestamp"},
                    {"name": "cost", "kind": "money"}
                ]
            },
            {
                "name": "ingredients",
                "kind": "array",
                "of": {
                    "kind": "object",
                    "fields": [
                        {"name": "item", "kind": "string", "required": true},
                        {"name": "quantity", "kind": "string"}
                    ]
                }
            }
        ]
    });
    let r = hub
        .call("POST", "/v1/types", Some(&maya), &[], Some(recipe_spec.clone()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Reserved names (including every SERVICE_SCOPES entry, notably "schema") are rejected with 400.
    for reserved in [
        "people",
        "bindings",
        "apps",
        "blobs",
        "sandboxes",
        "proposals",
        "schema",
    ] {
        let r = hub
            .call(
                "POST",
                "/v1/types",
                Some(&admin),
                &[],
                Some(json!({"name": reserved, "type_name": "x", "fields": []})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{reserved}: {}", r.body);
    }

    // Service scopes like "schema" cannot use the record-only `:extend` access level.
    let r = hub
        .call(
            "POST",
            "/v1/apps",
            Some(&admin),
            &[],
            Some(json!({"display_name": "Bad Scope", "scopes": ["schema:extend"]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Unknown top-level keys (e.g. typo "feilds") are rejected with 400.
    let r = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({"name": "notes", "feilds": [{"name": "body", "kind": "string"}]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Admin registers custom `recipes` collection; `id_prefix` auto-derived as "re".
    let r = hub
        .call("POST", "/v1/types", Some(&admin), &[], Some(recipe_spec.clone()))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["name"], "recipes");
    assert_eq!(r.body["id_prefix"], "re");
    assert_eq!(r.body["description"], "Family recipes");

    // Duplicate registration returns 409 Conflict.
    let r = hub
        .call("POST", "/v1/types", Some(&admin), &[], Some(recipe_spec))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // GET /v1/types now returns `people` and `recipes`.
    let r = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK);
    let names: Vec<&str> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["people", "recipes"]);

    // Full HTTP CRUD + nested timestamp normalization + CEL filter + ETag + delete/undelete + revisions + changes + stats.
    let blob_path = upload(&hub, &admin, b"chili-photo").await;
    let r = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Chili",
                "author": "people/alex",
                "photo": blob_path,
                "meta": {
                    "cooked_time": "2026-10-09T10:30:00-07:00",
                    "cost": {"amount": 24.50, "currency_code": "USD"}
                },
                "ingredients": [
                    {"item": "beans", "quantity": "2 cans"},
                    {"item": "tomatoes"}
                ]
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let recipe_id = r.body["id"].as_str().unwrap().to_string();
    assert!(recipe_id.starts_with("re"));
    assert_eq!(r.etag.as_deref(), Some("\"r1\""));
    assert_eq!(r.body["meta"]["cooked_time"], "2026-10-09T17:30:00Z");

    let r = hub
        .call(
            "GET",
            "/v1/recipes?filter=meta.cost.amount%20%3E%2020",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);

    let r = hub
        .call(
            "PATCH",
            &format!("/v1/recipes/{recipe_id}"),
            Some(&admin),
            &[("if-match", "\"r1\"")],
            Some(json!({"title": "Spicy Chili"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["title"], "Spicy Chili");
    assert_eq!(r.etag.as_deref(), Some("\"r2\""));

    let r = hub
        .call(
            "DELETE",
            &format!("/v1/recipes/{recipe_id}"),
            Some(&admin),
            &[("if-match", "\"r2\"")],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = hub
        .call(
            "POST",
            &format!("/v1/recipes/{recipe_id}:undelete"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = hub
        .call(
            "GET",
            &format!("/v1/recipes/{recipe_id}/revisions"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 4);

    let r = hub
        .call("GET", "/v1/changes?since=0", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let expected_path = format!("recipes/{recipe_id}");
    assert!(
        r.body["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == expected_path),
        "{}",
        r.body
    );

    let r = hub
        .call("GET", "/v1/homestead/stats", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["collections"]["recipes"], 1);

    // Backup & restore preserves dynamic `recipes` schema and record.
    let key = hub
        .call(
            "POST",
            "/v1/homestead:createRecoveryKey",
            Some(&admin),
            &[],
            None,
        )
        .await
        .body["recovery_key"]
        .as_str()
        .unwrap()
        .to_string();
    let backup_info = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], None)
        .await;
    assert_eq!(backup_info.status, StatusCode::OK, "{}", backup_info.body);
    let backup_name = backup_info.body["name"].as_str().unwrap();
    let backup_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{backup_name}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(backup_res.status(), StatusCode::OK);
    let backup_bytes = backup_res.into_body().collect().await.unwrap().to_bytes();

    let fresh = TestHub::new();
    let restore_res = raw(
        &fresh,
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restore")
            .header("x-setup-code", SETUP_CODE)
            .header("x-recovery-key", &key)
            .body(Body::from(backup_bytes))
            .unwrap(),
    )
    .await;
    assert_eq!(restore_res.status(), StatusCode::OK);

    let r = fresh
        .call("GET", "/v1/types", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let restored_names: Vec<&str> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(restored_names, ["people", "recipes"]);

    let r = fresh
        .call(
            "GET",
            &format!("/v1/recipes/{recipe_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["title"], "Spicy Chili");
}

#[tokio::test]
async fn app_schema_manifests_preview_collision_resolution_and_uninstall() {
    let (hub, admin) = TestHub::set_up().await;

    let recipes_coll = json!({
        "name": "recipes",
        "type_name": "recipe",
        "id_prefix": "rp",
        "description": "Family recipes",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "servings", "kind": "number"},
            {"name": "author", "kind": "reference", "collection": "people"}
        ]
    });

    // App 1 declares `recipes`.
    let app1 = bundle(
        "recipe-book",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["recipes:write", "people:read"],
            "collections": [recipes_coll],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Recipes</h1>")],
    );

    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(app1.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["schema_version"], 1);
    assert_eq!(r.body["new_collections"], json!(["recipes"]));
    assert_eq!(r.body["overlapping_collections"], json!([]));
    assert_eq!(r.body["collections"][0]["status"], "create");
    assert_eq!(r.body["collections"][0]["default_target"], "recipes");

    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(app1))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // `recipes` is now registered in /v1/types.
    let r = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "recipes"));

    // App 2 also declares `recipes` (colliding!) plus `meal_plans` referencing `recipes`.
    let app2 = bundle(
        "meal-planner",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["recipes:write", "meal_plans:write"],
            "collections": [
                recipes_coll,
                {
                    "name": "meal_plans",
                    "type_name": "meal_plan",
                    "fields": [
                        {"name": "day", "kind": "string", "required": true},
                        {"name": "recipe", "kind": "reference", "collection": "recipes"}
                    ]
                }
            ],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Meals</h1>")],
    );

    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(app2.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["new_collections"], json!(["meal_plans"]));
    assert_eq!(r.body["overlapping_collections"], json!(["recipes"]));
    assert_eq!(r.body["collections"][0]["status"], "conflict");
    assert_eq!(r.body["collections"][0]["existing_collection"], "recipes");
    assert_eq!(
        r.body["collections"][0]["default_target"],
        "meal_planner_recipes"
    );
    assert_eq!(r.body["collections"][1]["status"], "create");

    // Installing App 2 with default resolutions succeeds with zero collision.
    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(app2))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = hub
        .call(
            "GET",
            "/v1/bindings?app=meal-planner",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let meal_bindings = r.body["results"].as_array().unwrap();
    assert_eq!(meal_bindings.len(), 2);
    assert!(meal_bindings
        .iter()
        .any(|b| b["app_collection"] == "recipes" && b["target_collection"] == "meal_planner_recipes"));
    assert!(meal_bindings
        .iter()
        .any(|b| b["app_collection"] == "meal_plans" && b["target_collection"] == "meal_plans"));

    // App 3 uses explicit collection_resolutions: BindExisting onto `recipes` and CreateSeparate for `pantry`.
    let mut app3 = bundle(
        "chef-notes",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["recipes:write", "pantry:write"],
            "collections": [
                {
                    "name": "recipes",
                    "type_name": "recipe",
                    "fields": [
                        {"name": "name", "kind": "string", "required": true},
                        {"name": "stars", "kind": "number"}
                    ]
                },
                {
                    "name": "pantry",
                    "type_name": "pantry_item",
                    "fields": [{"name": "item", "kind": "string", "required": true}]
                }
            ],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Chef</h1>")],
    );
    app3["collection_resolutions"] = json!({
        "recipes": {
            "mode": "bind_existing",
            "target_collection": "recipes",
            "filter": "servings >= 2",
            "defaults": {"servings": 4},
            "field_map": {
                "name": "title",
                "stars": "ext.chef_notes.stars"
            }
        },
        "pantry": {
            "mode": "create_separate",
            "target_name": "kitchen_pantry"
        }
    });
    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(app3))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Filter bindings by target collection `recipes`: recipe-book + chef-notes.
    let r = hub
        .call(
            "GET",
            "/v1/bindings?collection=recipes",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let recipe_bindings = r.body["results"].as_array().unwrap();
    assert_eq!(recipe_bindings.len(), 2);
    let chef_b = recipe_bindings
        .iter()
        .find(|b| b["app_id"] == "chef-notes")
        .unwrap();
    assert_eq!(chef_b["filter"], "servings >= 2");
    assert_eq!(chef_b["defaults"]["servings"], 4);
    assert_eq!(chef_b["field_map"]["name"], "title");
    assert_eq!(chef_b["field_map"]["stars"], "ext.chef_notes.stars");

    // Verify `kitchen_pantry` was created by CreateSeparate.
    let r = hub
        .call(
            "GET",
            "/v1/bindings?app=chef-notes&collection=kitchen_pantry",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["results"][0]["app_collection"], "pantry");

    // Create a household recipe record with extension data from recipe-book and another app.
    let rec = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Sourdough",
                "servings": 6,
                "ext": {
                    "recipe_book": {"pinned": true},
                    "chef_notes": {"stars": 5}
                }
            })),
        )
        .await;
    assert_eq!(rec.status, StatusCode::OK, "{}", rec.body);
    let rec_id = rec.body["id"].as_str().unwrap();

    // Uninstalling recipe-book with data: "delete" cleans up its bindings and strips ext.recipe_book
    // while preserving the household `recipes` collection and record.
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-book:uninstall",
            Some(&admin),
            &[],
            Some(json!({"data": "delete"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["records_cleaned"], 1);

    let r = hub
        .call(
            "GET",
            "/v1/bindings?app=recipe-book",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body["results"].as_array().unwrap().is_empty());

    let r = hub
        .call(
            "GET",
            &format!("/v1/recipes/{rec_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["title"], "Sourdough");
    assert!(r.body["ext"].get("recipe_book").is_none());
    assert_eq!(r.body["ext"]["chef_notes"]["stars"], 5);
}

#[tokio::test]
async fn bindings_http_api_crud_validation_admin_auth_and_backup_round_trip() {
    let (hub, admin) = TestHub::set_up().await;
    let member = hub.person(&admin, "maya", "member").await;

    // Register a household collection `tasks`.
    let r = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "tasks",
                "type_name": "task",
                "id_prefix": "tk",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "list", "kind": "string"},
                    {"name": "done", "kind": "bool"}
                ]
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Non-admin receives 403 on GET / POST / DELETE /v1/bindings.
    let r = hub
        .call("GET", "/v1/bindings", Some(&member), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&member),
            &[],
            Some(json!({
                "app_id": "chores-app",
                "app_collection": "chores",
                "target_collection": "tasks"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("DELETE", "/v1/bindings/bd12345678", Some(&member), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Validation rejections: missing target (404), bad CEL (400), bad field_map (400).
    let r = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "chores-app",
                "app_collection": "chores",
                "target_collection": "missing_collection"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    let r = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "chores-app",
                "app_collection": "chores",
                "target_collection": "tasks",
                "filter": "list =="
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    let r = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "chores-app",
                "app_collection": "chores",
                "target_collection": "tasks",
                "field_map": {"label": "nonexistent_field"}
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Valid POST creates a binding; second POST with same (app_id, app_collection, schema_version) upserts it.
    let r = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "chores-app",
                "app_collection": "chores",
                "schema_version": 1,
                "target_collection": "tasks",
                "filter": "list == \"Chores\"",
                "defaults": {"list": "Chores"},
                "field_map": {
                    "label": "title",
                    "completed": "done",
                    "points": "ext.chores_app.points"
                }
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let binding_id = r.body["id"].as_str().unwrap().to_string();
    assert_eq!(r.body["path"], format!("bindings/{binding_id}"));

    let r = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "chores-app",
                "app_collection": "chores",
                "schema_version": 1,
                "target_collection": "tasks",
                "filter": "list == \"Weekly Chores\"",
                "defaults": {"list": "Weekly Chores"},
                "field_map": {"label": "title", "completed": "done"}
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["id"], binding_id);
    assert_eq!(r.body["filter"], "list == \"Weekly Chores\"");

    // Encrypted backup & restore preserves bindings.
    let key = hub
        .call(
            "POST",
            "/v1/homestead:createRecoveryKey",
            Some(&admin),
            &[],
            None,
        )
        .await
        .body["recovery_key"]
        .as_str()
        .unwrap()
        .to_string();
    let backup_info = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], None)
        .await;
    assert_eq!(backup_info.status, StatusCode::OK, "{}", backup_info.body);
    let backup_name = backup_info.body["name"].as_str().unwrap();
    let backup_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{backup_name}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(backup_res.status(), StatusCode::OK);
    let backup_bytes = backup_res.into_body().collect().await.unwrap().to_bytes();

    let fresh = TestHub::new();
    let restore_res = raw(
        &fresh,
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restore")
            .header("x-setup-code", SETUP_CODE)
            .header("x-recovery-key", &key)
            .body(Body::from(backup_bytes))
            .unwrap(),
    )
    .await;
    assert_eq!(restore_res.status(), StatusCode::OK);

    let r = fresh
        .call("GET", "/v1/bindings?app=chores-app", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["results"][0]["id"], binding_id);
    assert_eq!(r.body["results"][0]["filter"], "list == \"Weekly Chores\"");

    // Admin DELETE removes the binding; deleting again returns 404.
    let r = hub
        .call(
            "DELETE",
            &format!("/v1/bindings/{binding_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call(
            "DELETE",
            &format!("/v1/bindings/{binding_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}

#[tokio::test]
async fn binding_translation_crud_filters_etags_revisions_and_changes_feed() {
    let (hub, admin) = TestHub::set_up().await;

    // App A declares & owns household `tasks { title, done, list }`.
    let app_a = bundle(
        "app-a",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["tasks:write"],
            "collections": [{
                "name": "tasks",
                "type_name": "task",
                "id_prefix": "tk",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "done", "kind": "bool"},
                    {"name": "list", "kind": "string"}
                ]
            }]
        }),
        &[],
    );
    install(&hub, &admin, app_a).await;
    let tok_a = hub
        .call("POST", "/v1/apps/app-a:issueToken", Some(&admin), &[], None)
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // App B declares `chores { label, completed, points, notes }` bound to `tasks`
    // (`points` mapped explicitly to `ext.app_b.points`; `notes` unmapped -> spills to `ext.app_b.notes`).
    let mut app_b = bundle(
        "app-b",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["chores:write", "people:read"],
            "collections": [{
                "name": "chores",
                "type_name": "chore",
                "id_prefix": "ch",
                "fields": [
                    {"name": "label", "kind": "string", "required": true},
                    {"name": "completed", "kind": "bool"},
                    {"name": "points", "kind": "number"},
                    {"name": "notes", "kind": "string"}
                ]
            }]
        }),
        &[],
    );
    app_b["collection_resolutions"] = json!({
        "chores": {
            "mode": "bind_existing",
            "target_collection": "tasks",
            "filter": "list == \"Chores\"",
            "defaults": {"list": "Chores"},
            "field_map": {
                "label": "title",
                "completed": "done",
                "points": "ext.app_b.points"
            }
        }
    });
    install(&hub, &admin, app_b).await;
    let tok_b = hub
        .call("POST", "/v1/apps/app-b:issueToken", Some(&admin), &[], None)
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Capture initial sync cursor for App B.
    let init_feed = hub
        .call("GET", "/v1/changes", Some(&tok_b), &[], None)
        .await;
    assert_eq!(init_feed.status, StatusCode::OK, "{}", init_feed.body);
    let mut cursor_b = init_feed.body["next_cursor"].as_str().unwrap().to_string();

    // 1. App B creates a chore -> App A sees a unified `tasks` record with default `list: "Chores"` and `ext.app_b`.
    let created = hub
        .call(
            "POST",
            "/v1/chores",
            Some(&tok_b),
            &[],
            Some(json!({
                "label": "Mow lawn",
                "completed": false,
                "points": 10,
                "notes": "Back yard"
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let chore_id = created.body["id"].as_str().unwrap().to_string();
    assert_eq!(created.body["path"], format!("chores/{chore_id}"));
    assert_eq!(created.body["label"], "Mow lawn");
    assert_eq!(created.body["completed"], false);
    assert_eq!(created.body["points"], 10);
    assert_eq!(created.body["notes"], "Back yard");
    assert!(created.body.get("title").is_none());
    assert!(created.body.get("list").is_none());
    assert!(created.body.get("ext").is_none());
    assert_eq!(created.etag.as_deref(), Some("\"r1\""));

    let as_a = hub
        .call(
            "GET",
            &format!("/v1/tasks/{chore_id}"),
            Some(&tok_a),
            &[],
            None,
        )
        .await;
    assert_eq!(as_a.status, StatusCode::OK, "{}", as_a.body);
    assert_eq!(as_a.body["path"], format!("tasks/{chore_id}"));
    assert_eq!(as_a.body["title"], "Mow lawn");
    assert_eq!(as_a.body["done"], false);
    assert_eq!(as_a.body["list"], "Chores");
    assert_eq!(as_a.body["ext"]["app_b"]["points"], 10);
    assert_eq!(as_a.body["ext"]["app_b"]["notes"], "Back yard");

    // Create a second chore (higher points) and an unrelated Groceries task via App A.
    let chore2 = hub
        .call(
            "POST",
            "/v1/chores",
            Some(&tok_b),
            &[],
            Some(json!({"label": "Wash car", "completed": false, "points": 25})),
        )
        .await;
    assert_eq!(chore2.status, StatusCode::OK, "{}", chore2.body);
    let chore2_id = chore2.body["id"].as_str().unwrap().to_string();

    let grocery = hub
        .call(
            "POST",
            "/v1/tasks",
            Some(&tok_a),
            &[],
            Some(json!({"title": "Buy milk", "done": true, "list": "Groceries"})),
        )
        .await;
    assert_eq!(grocery.status, StatusCode::OK, "{}", grocery.body);
    let grocery_id = grocery.body["id"].as_str().unwrap().to_string();

    // 2. App A updates `done: true` on chore 1 -> App B sees it via filtered LIST, order_by, revisions, and /v1/changes.
    let upd_a = hub
        .call(
            "PATCH",
            &format!("/v1/tasks/{chore_id}"),
            Some(&tok_a),
            &[],
            Some(json!({"done": true})),
        )
        .await;
    assert_eq!(upd_a.status, StatusCode::OK, "{}", upd_a.body);
    assert_eq!(upd_a.etag.as_deref(), Some("\"r2\""));

    let list_done = hub
        .call(
            "GET",
            "/v1/chores?filter=completed==true",
            Some(&tok_b),
            &[],
            None,
        )
        .await;
    assert_eq!(list_done.status, StatusCode::OK, "{}", list_done.body);
    let rows = list_done.body["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "Groceries task must be omitted: {rows:?}");
    assert_eq!(rows[0]["path"], format!("chores/{chore_id}"));
    assert_eq!(rows[0]["label"], "Mow lawn");
    assert_eq!(rows[0]["completed"], true);
    assert_eq!(rows[0]["points"], 10);
    assert_eq!(rows[0]["notes"], "Back yard");

    let list_ordered = hub
        .call("GET", "/v1/chores?order_by=-points", Some(&tok_b), &[], None)
        .await;
    assert_eq!(list_ordered.status, StatusCode::OK, "{}", list_ordered.body);
    let ordered = list_ordered.body["results"].as_array().unwrap();
    assert_eq!(ordered.len(), 2);
    assert_eq!(ordered[0]["label"], "Wash car");
    assert_eq!(ordered[1]["label"], "Mow lawn");

    let revs = hub
        .call(
            "GET",
            &format!("/v1/chores/{chore_id}/revisions"),
            Some(&tok_b),
            &[],
            None,
        )
        .await;
    assert_eq!(revs.status, StatusCode::OK, "{}", revs.body);
    let rev_list = revs.body["results"].as_array().unwrap();
    assert_eq!(rev_list.len(), 2);
    assert_eq!(rev_list[0]["path"], format!("chores/{chore_id}/revisions/2"));
    assert_eq!(rev_list[0]["snapshot"]["path"], format!("chores/{chore_id}"));
    assert_eq!(rev_list[0]["snapshot"]["label"], "Mow lawn");
    assert_eq!(rev_list[0]["snapshot"]["completed"], true);
    assert_eq!(rev_list[0]["snapshot"]["points"], 10);

    let feed1 = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor_b}"),
            Some(&tok_b),
            &[],
            None,
        )
        .await;
    assert_eq!(feed1.status, StatusCode::OK, "{}", feed1.body);
    let entries1 = feed1.body["results"].as_array().unwrap();
    assert!(
        entries1
            .iter()
            .all(|e| !e["path"].as_str().unwrap().contains(&grocery_id)),
        "Groceries task must never appear in App B's /v1/changes: {entries1:?}"
    );
    let latest_mow = entries1
        .iter()
        .rfind(|e| e["path"] == format!("chores/{chore_id}"))
        .expect("expected chore upsert in feed");
    assert_eq!(latest_mow["op"], "upsert");
    assert_eq!(latest_mow["record"]["label"], "Mow lawn");
    assert_eq!(latest_mow["record"]["completed"], true);
    assert_eq!(latest_mow["record"]["points"], 10);
    cursor_b = feed1.body["next_cursor"].as_str().unwrap().to_string();

    // 3. Groceries task is completely invisible to App B (404 on GET/PATCH/DELETE/:undelete/revisions).
    for (method, path, body) in [
        ("GET", format!("/v1/chores/{grocery_id}"), None),
        (
            "PATCH",
            format!("/v1/chores/{grocery_id}"),
            Some(json!({"completed": false})),
        ),
        ("DELETE", format!("/v1/chores/{grocery_id}"), None),
        (
            "POST",
            format!("/v1/chores/{grocery_id}:undelete"),
            Some(json!({})),
        ),
        ("GET", format!("/v1/chores/{grocery_id}/revisions"), None),
    ] {
        let r = hub.call(method, &path, Some(&tok_b), &[], body).await;
        assert_eq!(
            r.status,
            StatusCode::NOT_FOUND,
            "{method} {path} should 404: {}",
            r.body
        );
    }

    // 4. JSON Merge Patch `null` deletion propagates through mapped & spilled ext fields.
    let del_fields = hub
        .call(
            "PATCH",
            &format!("/v1/chores/{chore_id}"),
            Some(&tok_b),
            &[("If-Match", "\"r2\"")],
            Some(json!({"points": null, "notes": null})),
        )
        .await;
    assert_eq!(del_fields.status, StatusCode::OK, "{}", del_fields.body);
    assert!(del_fields.body.get("points").is_none());
    assert!(del_fields.body.get("notes").is_none());
    assert_eq!(del_fields.etag.as_deref(), Some("\"r3\""));

    let as_a = hub
        .call(
            "GET",
            &format!("/v1/tasks/{chore_id}"),
            Some(&tok_a),
            &[],
            None,
        )
        .await;
    assert!(as_a.body["ext"]["app_b"].get("points").is_none());
    assert!(as_a.body["ext"]["app_b"].get("notes").is_none());

    // 5. ETag If-Match conflict detection works across both apps on the same underlying record.
    let bump_a = hub
        .call(
            "PATCH",
            &format!("/v1/tasks/{chore_id}"),
            Some(&tok_a),
            &[("If-Match", "\"r3\"")],
            Some(json!({"title": "Mow front lawn"})),
        )
        .await;
    assert_eq!(bump_a.status, StatusCode::OK, "{}", bump_a.body);
    assert_eq!(bump_a.etag.as_deref(), Some("\"r4\""));

    let stale_b = hub
        .call(
            "PATCH",
            &format!("/v1/chores/{chore_id}"),
            Some(&tok_b),
            &[("If-Match", "\"r3\"")],
            Some(json!({"points": 15})),
        )
        .await;
    assert_eq!(
        stale_b.status,
        StatusCode::PRECONDITION_FAILED,
        "{}",
        stale_b.body
    );

    let fresh_b = hub
        .call(
            "PATCH",
            &format!("/v1/chores/{chore_id}"),
            Some(&tok_b),
            &[("If-Match", "\"r4\"")],
            Some(json!({"points": 15})),
        )
        .await;
    assert_eq!(fresh_b.status, StatusCode::OK, "{}", fresh_b.body);
    assert_eq!(fresh_b.body["label"], "Mow front lawn");
    assert_eq!(fresh_b.body["points"], 15);
    assert_eq!(fresh_b.etag.as_deref(), Some("\"r5\""));

    // 6. Sync feed transitions: moving Chores -> Groceries emits `remove`;
    //    mutating/deleting Groceries emits nothing; moving back -> Chores emits `upsert`;
    //    delete + undelete emits `remove` then `upsert`.
    let drain = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor_b}"),
            Some(&tok_b),
            &[],
            None,
        )
        .await;
    cursor_b = drain.body["next_cursor"].as_str().unwrap().to_string();

    // Move chore2 from Chores -> Groceries.
    let r = hub
        .call(
            "PATCH",
            &format!("/v1/tasks/{chore2_id}"),
            Some(&tok_a),
            &[],
            Some(json!({"list": "Groceries"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Update chore2 while still in Groceries, and delete grocery_id (never matched Chores).
    let r = hub
        .call(
            "PATCH",
            &format!("/v1/tasks/{chore2_id}"),
            Some(&tok_a),
            &[],
            Some(json!({"title": "Wash car soap"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call(
            "DELETE",
            &format!("/v1/tasks/{grocery_id}"),
            Some(&tok_a),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    let feed2 = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor_b}"),
            Some(&tok_b),
            &[],
            None,
        )
        .await;
    assert_eq!(feed2.status, StatusCode::OK, "{}", feed2.body);
    let entries2 = feed2.body["results"].as_array().unwrap();
    assert_eq!(
        entries2.len(),
        1,
        "only the Chores->Groceries removal should appear: {entries2:?}"
    );
    assert_eq!(entries2[0]["op"], "remove");
    assert_eq!(entries2[0]["path"], format!("chores/{chore2_id}"));
    cursor_b = feed2.body["next_cursor"].as_str().unwrap().to_string();

    // Move chore2 back to Chores, then delete and undelete via App B.
    let r = hub
        .call(
            "PATCH",
            &format!("/v1/tasks/{chore2_id}"),
            Some(&tok_a),
            &[],
            Some(json!({"list": "Chores"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let del_b = hub
        .call(
            "DELETE",
            &format!("/v1/chores/{chore2_id}"),
            Some(&tok_b),
            &[],
            None,
        )
        .await;
    assert_eq!(del_b.status, StatusCode::OK, "{}", del_b.body);
    assert_eq!(del_b.body["path"], format!("chores/{chore2_id}"));
    assert!(del_b.body["delete_time"].is_string());

    let undel_b = hub
        .call(
            "POST",
            &format!("/v1/chores/{chore2_id}:undelete"),
            Some(&tok_b),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(undel_b.status, StatusCode::OK, "{}", undel_b.body);
    assert_eq!(undel_b.body["path"], format!("chores/{chore2_id}"));
    assert!(undel_b.body.get("delete_time").is_none());

    let feed3 = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor_b}"),
            Some(&tok_b),
            &[],
            None,
        )
        .await;
    let ops3: Vec<&str> = feed3.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["op"].as_str().unwrap())
        .collect();
    assert_eq!(ops3, vec!["upsert", "remove", "upsert"]);

    // 7. Direct passthrough for unbound collection (`people:read`) still works.
    let people = hub
        .call("GET", "/v1/people", Some(&tok_b), &[], None)
        .await;
    assert_eq!(people.status, StatusCode::OK, "{}", people.body);
    assert!(people.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "alex"));

    // 8. `X-Homestead-Schema-Version` selects versioned bindings and rejects invalid values.
    let v2_binding = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "app-b",
                "app_collection": "chores",
                "schema_version": 2,
                "target_collection": "tasks",
                "filter": "list == \"Chores\"",
                "defaults": {"list": "Chores"},
                "field_map": {
                    "name": "title",
                    "is_done": "done",
                    "score": "ext.app_b.points"
                }
            })),
        )
        .await;
    assert_eq!(v2_binding.status, StatusCode::OK, "{}", v2_binding.body);

    // Header 1 uses v1 binding (`label`, `completed`, `points`).
    let v1_get = hub
        .call(
            "GET",
            &format!("/v1/chores/{chore_id}"),
            Some(&tok_b),
            &[("X-Homestead-Schema-Version", "1")],
            None,
        )
        .await;
    assert_eq!(v1_get.status, StatusCode::OK, "{}", v1_get.body);
    assert_eq!(v1_get.body["label"], "Mow front lawn");
    assert_eq!(v1_get.body["completed"], true);
    assert_eq!(v1_get.body["points"], 15);
    assert!(v1_get.body.get("name").is_none());

    // Header 2 uses v2 binding (`name`, `is_done`, `score`).
    let v2_list = hub
        .call(
            "GET",
            "/v1/chores?filter=is_done==true",
            Some(&tok_b),
            &[("X-Homestead-Schema-Version", "2")],
            None,
        )
        .await;
    assert_eq!(v2_list.status, StatusCode::OK, "{}", v2_list.body);
    let v2_rows = v2_list.body["results"].as_array().unwrap();
    assert_eq!(v2_rows.len(), 1);
    assert_eq!(v2_rows[0]["name"], "Mow front lawn");
    assert_eq!(v2_rows[0]["is_done"], true);
    assert_eq!(v2_rows[0]["score"], 15);

    // `/v1/changes` respects `X-Homestead-Schema-Version`.
    let v2_feed = hub
        .call(
            "GET",
            "/v1/changes?since=0",
            Some(&tok_b),
            &[("X-Homestead-Schema-Version", "2")],
            None,
        )
        .await;
    assert_eq!(v2_feed.status, StatusCode::OK, "{}", v2_feed.body);
    assert!(v2_feed.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| {
            e["path"] == format!("chores/{chore_id}") && e["record"]["name"] == "Mow front lawn"
        }));

    // Invalid or zero `X-Homestead-Schema-Version` returns 400.
    for bad_ver in ["0", "abc", "-1"] {
        let r = hub
            .call(
                "GET",
                "/v1/chores",
                Some(&tok_b),
                &[("X-Homestead-Schema-Version", bad_ver)],
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad_ver}: {}", r.body);
        let r = hub
            .call(
                "GET",
                "/v1/changes",
                Some(&tok_b),
                &[("X-Homestead-Schema-Version", bad_ver)],
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad_ver}: {}", r.body);
    }
}

#[tokio::test]
async fn binding_translation_in_quickjs_handlers_and_triggers() {
    let (hub, admin) = TestHub::set_up().await;

    // Register `tasks { title, done, list }`.
    let r = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "tasks",
                "type_name": "task",
                "id_prefix": "tk",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "done", "kind": "bool"},
                    {"name": "list", "kind": "string"}
                ]
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let trigger_js = r#"
        function run(event) {
          if (!event.path.startsWith("chores/")) {
            throw new Error("expected projected chores path, got " + event.path);
          }
          if (typeof event.record.label !== "string") {
            throw new Error("expected projected label field");
          }
          homestead.records.update(event.path, { points: event.record.label.length });
          return { path: event.path, label: event.record.label };
        }
    "#;
    let manage_js = r#"
        function run() {
          const created = homestead.records.create("chores", {
            label: "Vacuum",
            completed: false,
            points: 7
          });
          const fetched = homestead.records.get(created.path);
          const listed = homestead.records.list("chores", {
            filter: "points >= 5",
            order_by: "-points"
          });
          return { created, fetched, listed: listed.results };
        }
    "#;

    let mut chore_bot = bundle(
        "chore-bot",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["chores:write"],
            "collections": [{
                "name": "chores",
                "type_name": "chore",
                "id_prefix": "ch",
                "fields": [
                    {"name": "label", "kind": "string", "required": true},
                    {"name": "completed", "kind": "bool"},
                    {"name": "points", "kind": "number"}
                ]
            }],
            "handlers": [
                {
                    "id": "auto-score",
                    "file": "score.js",
                    "triggers": [{"collection": "chores", "on": ["create"]}]
                },
                {
                    "id": "manage",
                    "file": "manage.js"
                }
            ]
        }),
        &[("score.js", trigger_js), ("manage.js", manage_js)],
    );
    chore_bot["collection_resolutions"] = json!({
        "chores": {
            "mode": "bind_existing",
            "target_collection": "tasks",
            "filter": "list == \"Chores\"",
            "defaults": {"list": "Chores"},
            "field_map": {
                "label": "title",
                "completed": "done",
                "points": "ext.chore_bot.points"
            }
        }
    });
    install(&hub, &admin, chore_bot).await;

    // Creating a Groceries task must NOT trigger `chore-bot`.
    let groc = hub
        .call(
            "POST",
            "/v1/tasks?id=groc1",
            Some(&admin),
            &[],
            Some(json!({"title": "Eggs", "done": false, "list": "Groceries"})),
        )
        .await;
    assert_eq!(groc.status, StatusCode::OK, "{}", groc.body);

    // Creating a Chores task MUST trigger `auto-score` with a projected `chores/ch1` record.
    let ch = hub
        .call(
            "POST",
            "/v1/tasks?id=ch1",
            Some(&admin),
            &[],
            Some(json!({"title": "Sweep", "done": false, "list": "Chores"})),
        )
        .await;
    assert_eq!(ch.status, StatusCode::OK, "{}", ch.body);

    let mut points = Value::Null;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = hub
            .call("GET", "/v1/tasks/ch1", Some(&admin), &[], None)
            .await;
        if !r.body["ext"]["chore_bot"]["points"].is_null() {
            points = r.body["ext"]["chore_bot"]["points"].clone();
            break;
        }
    }
    assert_eq!(points, json!(5), "auto-score should set points = len('Sweep')");

    // Wait briefly and verify Groceries never triggered and self-update never re-triggered.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let runs = hub
        .call("GET", "/v1/apps/chore-bot/runs", Some(&admin), &[], None)
        .await;
    assert_eq!(runs.status, StatusCode::OK, "{}", runs.body);
    let run_list = runs.body["results"].as_array().unwrap();
    assert_eq!(run_list.len(), 1, "expected exactly 1 trigger run: {run_list:?}");
    assert_eq!(run_list[0]["status"], "succeeded");
    assert_eq!(run_list[0]["result"]["path"], "chores/ch1");
    assert_eq!(run_list[0]["result"]["label"], "Sweep");

    // Verify Groceries record was untouched.
    let groc_after = hub
        .call("GET", "/v1/tasks/groc1", Some(&admin), &[], None)
        .await;
    assert!(groc_after.body.get("ext").is_none());

    // Run on-demand `manage` handler exercising homestead.records.{create,get,list} via binding.
    let run = hub
        .call(
            "POST",
            "/v1/apps/chore-bot:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "manage"})),
        )
        .await;
    assert_eq!(run.status, StatusCode::OK, "{}", run.body);
    assert_eq!(run.body["status"], "succeeded", "{}", run.body);
    let out = &run.body["result"];
    let vac_path = out["created"]["path"].as_str().unwrap();
    assert!(vac_path.starts_with("chores/"), "{vac_path}");
    assert_eq!(out["fetched"]["label"], "Vacuum");
    assert_eq!(out["fetched"]["points"], 7);
    let listed = out["listed"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "must see Vacuum and Sweep, not Eggs: {listed:?}");
    assert_eq!(listed[0]["label"], "Vacuum");
    assert_eq!(listed[1]["label"], "Sweep");

    // Verify `Vacuum` landed in household `tasks` with `list: "Chores"` and `ext.chore_bot.points: 7`.
    let vac_id = out["created"]["id"].as_str().unwrap();
    let raw_vac = hub
        .call("GET", &format!("/v1/tasks/{vac_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(raw_vac.status, StatusCode::OK, "{}", raw_vac.body);
    assert_eq!(raw_vac.body["title"], "Vacuum");
    assert_eq!(raw_vac.body["list"], "Chores");
    assert_eq!(raw_vac.body["ext"]["chore_bot"]["points"], 7);
}

async fn connect_app_with_payload(
    hub: &TestHub,
    client: &str,
    redirect: &str,
    scope: &str,
    who: &str,
    approve_body: Value,
) -> (Value, Value) {
    use base64::Engine;
    use sha2::Digest;
    let verifier = "w".repeat(50);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let q = form(&[
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", redirect),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", "s1"),
        ("scope", scope),
    ]);
    let req = Request::builder()
        .uri(format!("/oauth/authorize?{q}"))
        .header("host", "ellis.example.com")
        .body(Body::empty())
        .unwrap();
    let res = raw(hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    let id = location.rsplit('/').next().unwrap().to_string();
    let request = hub
        .call(
            "GET",
            &format!("/v1/oauth-requests/{id}"),
            Some(who),
            &[],
            None,
        )
        .await
        .body;
    let r = hub
        .call(
            "POST",
            &format!("/v1/oauth-requests/{id}:approve"),
            Some(who),
            &[],
            Some(approve_body),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let back = r.body["redirect_uri"].as_str().unwrap().to_string();
    let code = back
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();
    let token_body = form(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("client_id", client),
        ("redirect_uri", redirect),
        ("code_verifier", &verifier),
    ]);
    let token_res = raw(
        hub,
        Request::builder()
            .method("POST")
            .uri("/oauth/token")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(token_body))
            .unwrap(),
    )
    .await;
    assert_eq!(token_res.status(), StatusCode::OK);
    let tokens: Value =
        serde_json::from_slice(&token_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    (request, tokens)
}

#[tokio::test]
async fn native_signin_schema_handshake_share_keep_separate_and_admin_inline() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    // Seed an existing household `tasks` collection with one record.
    hub.register_types(&admin, &["tasks"]).await;
    let r = hub
        .call(
            "POST",
            "/v1/tasks?id=milk",
            Some(&admin),
            &[],
            Some(json!({"title": "Buy milk", "done": false, "list": "Groceries"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Invalid registration metadata & invalid scopes are rejected with OAuth 400 errors.
    let bad_meta = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Bad App",
                "redirect_uris": ["app.bad:/oauth"],
                "collections": [{"name": "people", "type_name": "person", "fields": []}]
            })),
        )
        .await;
    assert_eq!(bad_meta.status, StatusCode::BAD_REQUEST, "{}", bad_meta.body);
    assert_eq!(bad_meta.body["error"], "invalid_client_metadata");

    let bad_scope = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Bad Scope App",
                "redirect_uris": ["app.badscope:/oauth"],
                "scopes": ["undeclared_coll:write"]
            })),
        )
        .await;
    assert_eq!(bad_scope.status, StatusCode::BAD_REQUEST, "{}", bad_scope.body);
    assert_eq!(bad_scope.body["error"], "invalid_scope");

    // -----------------------------------------------------------------------
    // Path 1: Native app (NO website) registers with `chores` -> member Maya
    // connects -> admin sees `overlap_suggestions` -> approves with SHARE.
    // -----------------------------------------------------------------------
    let reg1 = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Chorely Mobile",
                "redirect_uris": ["app.chorely.mobile:/oauth"],
                "schema_version": 1,
                "scopes": ["chores:write"],
                "collections": [{
                    "name": "chores",
                    "type_name": "chore",
                    "description": "Household chores with points",
                    "fields": [
                        {"name": "label", "kind": "string", "required": true},
                        {"name": "completed", "kind": "bool"},
                        {"name": "points", "kind": "number"}
                    ]
                }]
            })),
        )
        .await;
    assert_eq!(reg1.status, StatusCode::CREATED, "{}", reg1.body);
    assert_eq!(reg1.body["schema_version"], 1);
    assert_eq!(reg1.body["collections"][0]["name"], "chores");
    assert_eq!(reg1.body["collections"][0]["id_prefix"], "ch");
    let client1 = reg1.body["client_id"].as_str().unwrap().to_string();

    // Even if a non-admin sends collection_resolutions, it must NOT bypass admin approval.
    let (req1, tok1) = connect_app_with_payload(
        &hub,
        &client1,
        "app.chorely.mobile:/oauth",
        "chores:write",
        &maya,
        json!({
            "collection_resolutions": {
                "chores": {"mode": "create_separate", "target_name": "sneaky_chores"}
            }
        }),
    )
    .await;
    assert_eq!(req1["schema_version"], 1);
    assert_eq!(req1["collections"][0]["name"], "chores");
    assert_eq!(req1["overlap_suggestions"][0]["app_collection"], "chores");
    assert_eq!(req1["overlap_suggestions"][0]["target_collection"], "tasks");
    let maya_token1 = tok1["access_token"].as_str().unwrap().to_string();

    // Still waiting for admin: 403 on chores and `sneaky_chores` was NOT created.
    let r = hub
        .call("GET", "/v1/chores", Some(&maya_token1), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let types_before = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert!(!types_before.body.to_string().contains("sneaky_chores"));

    // Admin fetches pending approvals and gets ready-to-use `overlap_suggestions`.
    let approvals = hub
        .call("GET", "/v1/app-approvals", Some(&admin), &[], None)
        .await;
    assert_eq!(approvals.status, StatusCode::OK, "{}", approvals.body);
    let pending = approvals.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["client_id"] == client1)
        .expect("pending approval");
    assert_eq!(pending["state"], "pending");
    assert_eq!(pending["schema_version"], 1);
    assert_eq!(pending["collections"][0]["name"], "chores");
    let key1 = pending["app_key"].as_str().unwrap().to_string();
    assert_eq!(req1["app_key"], key1, "app_key must be deterministic");
    let sug1 = &pending["overlap_suggestions"][0];
    assert_eq!(sug1["app_collection"], "chores");
    assert_eq!(sug1["target_collection"], "tasks");
    assert_eq!(sug1["field_map"]["label"], "title");
    assert_eq!(sug1["field_map"]["completed"], "done");
    let points_target = sug1["field_map"]["points"].as_str().unwrap().to_string();
    assert!(
        points_target.starts_with("ext.") && points_target.ends_with(".points"),
        "{points_target}"
    );

    // Admin approves with SHARE (`bind_existing`) using the suggested `field_map`.
    let approve1 = hub
        .call(
            "POST",
            &format!("/v1/app-approvals/{key1}:approve"),
            Some(&admin),
            &[],
            Some(json!({
                "collection_resolutions": {
                    "chores": {
                        "mode": "bind_existing",
                        "target_collection": sug1["target_collection"],
                        "field_map": sug1["field_map"]
                    }
                }
            })),
        )
        .await;
    assert_eq!(approve1.status, StatusCode::OK, "{}", approve1.body);
    assert_eq!(approve1.body["state"], "approved");

    // Native token immediately creates & reads through its local `chores` schema onto shared `tasks`!
    let created_chore = hub
        .call(
            "POST",
            "/v1/chores",
            Some(&maya_token1),
            &[],
            Some(json!({"label": "Mow lawn", "completed": false, "points": 10})),
        )
        .await;
    assert_eq!(created_chore.status, StatusCode::OK, "{}", created_chore.body);
    let chore_id = created_chore.body["id"].as_str().unwrap().to_string();
    assert_eq!(created_chore.body["path"], format!("chores/{chore_id}"));
    assert_eq!(created_chore.body["label"], "Mow lawn");
    assert_eq!(created_chore.body["completed"], false);
    assert_eq!(created_chore.body["points"], 10);

    // Admin sees it in `tasks` as a first-class household task, and marks it done.
    let raw_task = hub
        .call("GET", &format!("/v1/tasks/{chore_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(raw_task.status, StatusCode::OK, "{}", raw_task.body);
    assert_eq!(raw_task.body["title"], "Mow lawn");
    assert_eq!(raw_task.body["done"], false);
    let ns1 = points_target.split('.').nth(1).unwrap();
    assert_eq!(raw_task.body["ext"][ns1]["points"], 10);

    let patched = hub
        .call(
            "PATCH",
            &format!("/v1/tasks/{chore_id}"),
            Some(&admin),
            &[],
            Some(json!({"done": true})),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);

    // Native app queries `chores` with its local filter `completed == true`.
    let listed_chores = hub
        .call(
            "GET",
            "/v1/chores?filter=completed==true",
            Some(&maya_token1),
            &[],
            None,
        )
        .await;
    assert_eq!(listed_chores.status, StatusCode::OK, "{}", listed_chores.body);
    let chore_rows = listed_chores.body["results"].as_array().unwrap();
    assert_eq!(chore_rows.len(), 1, "{chore_rows:?}");
    assert_eq!(chore_rows[0]["label"], "Mow lawn");
    assert_eq!(chore_rows[0]["completed"], true);

    // -----------------------------------------------------------------------
    // Path 2: Second native app -> member connects -> admin chooses KEEP SEPARATE.
    // -----------------------------------------------------------------------
    let reg2 = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Kid Chores",
                "redirect_uris": ["app.kidchores:/oauth"],
                "collections": [{
                    "name": "chores",
                    "type_name": "chore",
                    "fields": [
                        {"name": "label", "kind": "string", "required": true},
                        {"name": "completed", "kind": "bool"},
                        {"name": "stars", "kind": "number"}
                    ]
                }]
            })),
        )
        .await;
    assert_eq!(reg2.status, StatusCode::CREATED, "{}", reg2.body);
    let client2 = reg2.body["client_id"].as_str().unwrap().to_string();

    let (req2, tok2) = connect_app_with_payload(
        &hub,
        &client2,
        "app.kidchores:/oauth",
        "chores:write",
        &maya,
        json!({}),
    )
    .await;
    let key2 = req2["app_key"].as_str().unwrap().to_string();
    let maya_token2 = tok2["access_token"].as_str().unwrap().to_string();

    let approve2 = hub
        .call(
            "POST",
            &format!("/v1/app-approvals/{key2}:approve"),
            Some(&admin),
            &[],
            Some(json!({
                "collection_resolutions": {
                    "chores": {
                        "mode": "create_separate",
                        "target_name": "kid_chores"
                    }
                }
            })),
        )
        .await;
    assert_eq!(approve2.status, StatusCode::OK, "{}", approve2.body);

    let kid_created = hub
        .call(
            "POST",
            "/v1/chores",
            Some(&maya_token2),
            &[],
            Some(json!({"label": "Make bed", "completed": false, "stars": 3})),
        )
        .await;
    assert_eq!(kid_created.status, StatusCode::OK, "{}", kid_created.body);
    assert!(kid_created.body["path"]
        .as_str()
        .unwrap()
        .starts_with("chores/"));

    // Kid Chores sees ONLY its isolated collection (not `Buy milk` or `Mow lawn`).
    let kid_list = hub
        .call("GET", "/v1/chores", Some(&maya_token2), &[], None)
        .await;
    assert_eq!(kid_list.status, StatusCode::OK, "{}", kid_list.body);
    let kid_rows = kid_list.body["results"].as_array().unwrap();
    assert_eq!(kid_rows.len(), 1, "{kid_rows:?}");
    assert_eq!(kid_rows[0]["label"], "Make bed");
    assert_eq!(kid_rows[0]["stars"], 3);

    // Household `tasks` was untouched by Kid Chores, while `kid_chores` holds its record.
    let tasks_all = hub.call("GET", "/v1/tasks", Some(&admin), &[], None).await;
    assert!(!tasks_all.body.to_string().contains("Make bed"));
    let sep_all = hub
        .call("GET", "/v1/kid_chores", Some(&admin), &[], None)
        .await;
    assert_eq!(sep_all.status, StatusCode::OK, "{}", sep_all.body);
    assert_eq!(sep_all.body["results"].as_array().unwrap().len(), 1);

    // -----------------------------------------------------------------------
    // Path 3: Admin inline connect via GET /v1/oauth-requests/{id} and
    // POST /v1/oauth-requests/{id}:approve with `collection_resolutions`.
    // -----------------------------------------------------------------------
    let reg3 = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Family ToDos",
                "redirect_uris": ["app.familytodos:/oauth"],
                "collections": [{
                    "name": "todos",
                    "type_name": "todo",
                    "fields": [
                        {"name": "name", "kind": "string", "required": true},
                        {"name": "checked", "kind": "bool"}
                    ]
                }]
            })),
        )
        .await;
    assert_eq!(reg3.status, StatusCode::CREATED, "{}", reg3.body);
    let client3 = reg3.body["client_id"].as_str().unwrap().to_string();

    // Start OAuth as admin, inspect overlap_suggestions on GET /v1/oauth-requests/{id},
    // then approve inline with `bind_existing` onto `tasks`.
    let (req3, tok3) = {
        use base64::Engine;
        use sha2::Digest;
        let verifier = "z".repeat(50);
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(sha2::Sha256::digest(verifier.as_bytes()));
        let q = form(&[
            ("response_type", "code"),
            ("client_id", &client3),
            ("redirect_uri", "app.familytodos:/oauth"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", "s3"),
            ("scope", "todos:write"),
        ]);
        let res = raw(
            &hub,
            Request::builder()
                .uri(format!("/oauth/authorize?{q}"))
                .header("host", "ellis.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::FOUND);
        let loc = res.headers()["location"].to_str().unwrap().to_string();
        let req_id = loc.rsplit('/').next().unwrap().to_string();

        let fetched = hub
            .call(
                "GET",
                &format!("/v1/oauth-requests/{req_id}"),
                Some(&admin),
                &[],
                None,
            )
            .await;
        assert_eq!(fetched.status, StatusCode::OK, "{}", fetched.body);
        let sug = &fetched.body["overlap_suggestions"][0];
        assert_eq!(sug["app_collection"], "todos");
        assert_eq!(sug["target_collection"], "tasks");
        assert_eq!(sug["field_map"]["name"], "title");
        assert_eq!(sug["field_map"]["checked"], "done");

        let approved = hub
            .call(
                "POST",
                &format!("/v1/oauth-requests/{req_id}:approve"),
                Some(&admin),
                &[],
                Some(json!({
                    "collection_resolutions": {
                        "todos": {
                            "mode": "bind_existing",
                            "target_collection": sug["target_collection"],
                            "field_map": sug["field_map"]
                        }
                    }
                })),
            )
            .await;
        assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
        let back = approved.body["redirect_uri"].as_str().unwrap().to_string();
        let code = back
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .to_string();
        let token_body = form(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", &client3),
            ("redirect_uri", "app.familytodos:/oauth"),
            ("code_verifier", &verifier),
        ]);
        let token_res = raw(
            &hub,
            Request::builder()
                .method("POST")
                .uri("/oauth/token")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(token_body))
                .unwrap(),
        )
        .await;
        assert_eq!(token_res.status(), StatusCode::OK);
        let tokens: Value = serde_json::from_slice(
            &token_res.into_body().collect().await.unwrap().to_bytes(),
        )
        .unwrap();
        (fetched.body, tokens)
    };
    assert_eq!(req3["household"], "new");
    let admin_todo_token = tok3["access_token"].as_str().unwrap().to_string();

    let created_todo = hub
        .call(
            "POST",
            "/v1/todos",
            Some(&admin_todo_token),
            &[],
            Some(json!({"name": "Take out trash", "checked": true})),
        )
        .await;
    assert_eq!(created_todo.status, StatusCode::OK, "{}", created_todo.body);
    let todo_id = created_todo.body["id"].as_str().unwrap().to_string();

    let raw_trash = hub
        .call("GET", &format!("/v1/tasks/{todo_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(raw_trash.status, StatusCode::OK, "{}", raw_trash.body);
    assert_eq!(raw_trash.body["title"], "Take out trash");
    assert_eq!(raw_trash.body["done"], true);
}

#[tokio::test]
async fn sync_schema_two_tier_evolution_and_mixed_version_devices() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    let v1_recipes = json!({
        "name": "recipes",
        "type_name": "recipe",
        "id_prefix": "rp",
        "description": "Family recipes",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "course", "kind": "enum", "values": ["breakfast", "dinner"], "required": true}
        ]
    });

    // Install bundled app `recipe-app` with schema_version 1 and issue an app token.
    install(
        &hub,
        &admin,
        bundle(
            "recipe-app",
            "1.0.0",
            json!({
                "display_name": "Recipe App",
                "schema_version": 1,
                "collections": [v1_recipes],
                "permissions": ["recipes:write", "cookbooks:write"],
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Recipes</h1>")],
        ),
    )
    .await;
    let tok_res = hub
        .call("POST", "/v1/apps/recipe-app:issueToken", Some(&admin), &[], None)
        .await;
    assert_eq!(tok_res.status, StatusCode::OK, "{}", tok_res.body);
    let app_token = tok_res.body["token"].as_str().unwrap().to_string();

    // Also create another app to test authorization isolation.
    let other_app = hub
        .call(
            "POST",
            "/v1/apps?id=other-app",
            Some(&admin),
            &[],
            Some(json!({"display_name": "Other", "scopes": ["recipes:read"]})),
        )
        .await;
    assert_eq!(other_app.status, StatusCode::OK);
    let other_tok = hub
        .call("POST", "/v1/apps/other-app:issueToken", Some(&admin), &[], None)
        .await;
    let other_token = other_tok.body["token"].as_str().unwrap().to_string();

    // Authorization: non-admin member and other app are rejected with 403.
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&maya),
            &[],
            Some(json!({"schema_version": 1, "collections": [v1_recipes]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&other_token),
            &[],
            Some(json!({"schema_version": 1, "collections": [v1_recipes]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // 1. Unchanged schema returns `status: "unchanged"`.
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&app_token),
            &[],
            Some(json!({"schema_version": 1, "collections": [v1_recipes]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["status"], "unchanged");
    assert_eq!(r.body["schema_version"], 1);

    // 2. Additive evolution (optional field + new enum value + relax required + new non-colliding collection).
    let v2_recipes = json!({
        "name": "recipes",
        "type_name": "recipe",
        "id_prefix": "rp",
        "description": "Family recipes",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "course", "kind": "enum", "values": ["breakfast", "dinner", "dessert"], "required": false},
            {"name": "prep_minutes", "kind": "number", "required": false}
        ]
    });
    let v2_cookbooks = json!({
        "name": "cookbooks",
        "type_name": "cookbook",
        "id_prefix": "cb",
        "fields": [
            {"name": "name", "kind": "string", "required": true}
        ]
    });

    // Modifying schema without bumping schema_version is rejected with 400.
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&app_token),
            &[],
            Some(json!({"schema_version": 1, "collections": [v2_recipes, v2_cookbooks]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Bumping to v2 auto-applies immediately!
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&app_token),
            &[],
            Some(json!({"schema_version": 2, "collections": [v2_recipes, v2_cookbooks]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["status"], "applied");
    assert_eq!(r.body["schema_version"], 2);
    assert!(!r.body["changes"].as_array().unwrap().is_empty());

    // Downgrade attempt (v1 after v2) is rejected with 400.
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&app_token),
            &[],
            Some(json!({"schema_version": 1, "collections": [v1_recipes]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Audit log recorded `schema.auto_evolve`.
    let events = hub
        .call("GET", "/v1/auth-events", Some(&admin), &[], None)
        .await;
    assert_eq!(events.status, StatusCode::OK);
    assert!(
        events.body["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["action"] == "schema.auto_evolve"
                && e["target"]
                    .as_str()
                    .unwrap_or("")
                    .contains("apps/recipe-app")),
        "{}",
        events.body
    );

    // Both v1 and v2 bindings exist (v1 preserved!), and `cookbooks` was provisioned.
    let bindings = hub
        .call(
            "GET",
            "/v1/bindings?app=recipe-app",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(bindings.status, StatusCode::OK);
    let bs = bindings.body["results"].as_array().unwrap();
    assert!(bs
        .iter()
        .any(|b| b["app_collection"] == "recipes" && b["schema_version"] == 1));
    assert!(bs
        .iter()
        .any(|b| b["app_collection"] == "recipes" && b["schema_version"] == 2));
    assert!(bs
        .iter()
        .any(|b| b["app_collection"] == "cookbooks" && b["schema_version"] == 2));

    // Target `recipes` schema gained `prep_minutes` and `"dessert"`, and `cookbooks` exists.
    let types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    let recipes_type = types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "recipes")
        .unwrap();
    assert!(recipes_type["fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "prep_minutes"));
    assert!(types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "cookbooks"));

    // 3. Breaking evolution (rename `title` -> `dish_name` and change `prep_minutes` to string).
    let v3_recipes = json!({
        "name": "recipes",
        "type_name": "recipe",
        "id_prefix": "rp",
        "description": "Family recipes",
        "fields": [
            {"name": "dish_name", "kind": "string", "required": true},
            {"name": "course", "kind": "enum", "values": ["breakfast", "dinner", "dessert"], "required": false},
            {"name": "prep_minutes", "kind": "string", "required": false}
        ]
    });

    let r1 = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&app_token),
            &[],
            Some(json!({"schema_version": 3, "collections": [v3_recipes, v2_cookbooks]})),
        )
        .await;
    assert_eq!(r1.status, StatusCode::OK, "{}", r1.body);
    assert_eq!(r1.body["status"], "pending_approval");
    let proposal_path = r1.body["proposal"].as_str().unwrap().to_string();
    assert!(proposal_path.starts_with("proposals/pr"), "{proposal_path}");
    let changes = r1.body["changes"].as_array().unwrap();
    assert!(changes.iter().any(|c| c["tier"] == "breaking"));

    // Calling `:syncSchema` a second time reuses the exact same open proposal (zero duplicates!).
    let r2 = hub
        .call(
            "POST",
            "/v1/apps/recipe-app:syncSchema",
            Some(&app_token),
            &[],
            Some(json!({"schema_version": 3, "collections": [v3_recipes, v2_cookbooks]})),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.body);
    assert_eq!(r2.body["status"], "pending_approval");
    assert_eq!(r2.body["proposal"], proposal_path);

    let open_props = hub
        .call("GET", "/v1/proposals?state=open", Some(&admin), &[], None)
        .await;
    let migration_props: Vec<&Value> = open_props.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kind"] == "schema_migration")
        .collect();
    assert_eq!(migration_props.len(), 1, "must not duplicate open proposal");

    // Household `recipes` was NOT mutated while proposal is open!
    let types_before = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    let recipes_before = types_before.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "recipes")
        .unwrap();
    assert!(recipes_before["fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "title"));
    assert!(!recipes_before["fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "dish_name"));

    // 4. Approve the breaking migration proposal with compatibility v3 bindings so v1 & v3 coexist!
    let approve = hub
        .call(
            "POST",
            &format!("/v1/{proposal_path}:approve"),
            Some(&admin),
            &[],
            Some(json!({
                "bindings": [{
                    "app_collection": "recipes",
                    "target_collection": "recipes",
                    "field_map": {
                        "dish_name": "title",
                        "prep_minutes": "ext.recipe_app.prep_minutes"
                    }
                }]
            })),
        )
        .await;
    assert_eq!(approve.status, StatusCode::OK, "{}", approve.body);
    assert_eq!(approve.body["state"], "applied");

    // 5. Mixed-version concurrent devices (Device A on v1, Device B on v3) share the same records!
    let created_v1 = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&app_token),
            &[("x-homestead-schema-version", "1")],
            Some(json!({"title": "Pasta", "course": "dinner"})),
        )
        .await;
    assert_eq!(created_v1.status, StatusCode::OK, "{}", created_v1.body);
    let rec_id = created_v1.body["id"].as_str().unwrap().to_string();
    assert_eq!(created_v1.body["title"], "Pasta");

    // Device B (v3) reads the record via its renamed `dish_name` field and updates it!
    let read_v3 = hub
        .call(
            "GET",
            &format!("/v1/recipes/{rec_id}"),
            Some(&app_token),
            &[("x-homestead-schema-version", "3")],
            None,
        )
        .await;
    assert_eq!(read_v3.status, StatusCode::OK, "{}", read_v3.body);
    assert_eq!(read_v3.body["dish_name"], "Pasta");
    assert_eq!(read_v3.body["course"], "dinner");

    let patch_v3 = hub
        .call(
            "PATCH",
            &format!("/v1/recipes/{rec_id}"),
            Some(&app_token),
            &[("x-homestead-schema-version", "3")],
            Some(json!({"dish_name": "Cacio e Pepe", "prep_minutes": "20 min"})),
        )
        .await;
    assert_eq!(patch_v3.status, StatusCode::OK, "{}", patch_v3.body);
    assert_eq!(patch_v3.body["dish_name"], "Cacio e Pepe");
    assert_eq!(patch_v3.body["prep_minutes"], "20 min");

    // Device A (v1) immediately sees the updated title under its v1 field name!
    let read_v1 = hub
        .call(
            "GET",
            &format!("/v1/recipes/{rec_id}"),
            Some(&app_token),
            &[("x-homestead-schema-version", "1")],
            None,
        )
        .await;
    assert_eq!(read_v1.status, StatusCode::OK, "{}", read_v1.body);
    assert_eq!(read_v1.body["title"], "Cacio e Pepe");
    assert_eq!(read_v1.body["course"], "dinner");

    // Both v1 and v3 devices receive projected events on `/v1/changes`.
    let feed_v1 = hub
        .call(
            "GET",
            "/v1/changes?since=0",
            Some(&app_token),
            &[("x-homestead-schema-version", "1")],
            None,
        )
        .await;
    assert_eq!(feed_v1.status, StatusCode::OK, "{}", feed_v1.body);
    let last_v1 = feed_v1.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["path"] == format!("recipes/{rec_id}"))
        .unwrap();
    assert_eq!(last_v1["record"]["title"], "Cacio e Pepe");

    let feed_v3 = hub
        .call(
            "GET",
            "/v1/changes?since=0",
            Some(&app_token),
            &[("x-homestead-schema-version", "3")],
            None,
        )
        .await;
    assert_eq!(feed_v3.status, StatusCode::OK, "{}", feed_v3.body);
    let last_v3 = feed_v3.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["path"] == format!("recipes/{rec_id}"))
        .unwrap();
    assert_eq!(last_v3["record"]["dish_name"], "Cacio e Pepe");
    assert_eq!(last_v3["record"]["prep_minutes"], "20 min");

    // 6. Revert the `schema_migration` proposal and verify v3 binding is removed while v1 & v2 stay!
    let revert = hub
        .call(
            "POST",
            &format!("/v1/{proposal_path}:revert"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(revert.status, StatusCode::OK, "{}", revert.body);
    assert_eq!(revert.body["state"], "reverted");

    let bindings_after = hub
        .call(
            "GET",
            "/v1/bindings?app=recipe-app",
            Some(&admin),
            &[],
            None,
        )
        .await;
    let bs_after = bindings_after.body["results"].as_array().unwrap();
    assert!(bs_after
        .iter()
        .any(|b| b["app_collection"] == "recipes" && b["schema_version"] == 1));
    assert!(bs_after
        .iter()
        .any(|b| b["app_collection"] == "recipes" && b["schema_version"] == 2));
    assert!(!bs_after.iter().any(|b| b["schema_version"] == 3));
}

#[tokio::test]
async fn upsert_binding_proposal_preview_approve_and_revert() {
    let (hub, admin) = TestHub::set_up().await;

    // Register `tasks` and create a sample record.
    let reg = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "tasks",
                "type_name": "task",
                "id_prefix": "tk",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "list", "kind": "string", "required": false}
                ]
            })),
        )
        .await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);

    let created = hub
        .call(
            "POST",
            "/v1/tasks",
            Some(&admin),
            &[],
            Some(json!({"title": "Take out bins", "list": "Chores"})),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);

    let app = hub
        .call(
            "POST",
            "/v1/apps?id=chores-lite",
            Some(&admin),
            &[],
            Some(json!({"display_name": "Chores Lite", "scopes": ["chores:write"]})),
        )
        .await;
    assert_eq!(app.status, StatusCode::OK);
    let tok = hub
        .call("POST", "/v1/apps/chores-lite:issueToken", Some(&admin), &[], None)
        .await;
    let chores_token = tok.body["token"].as_str().unwrap().to_string();

    // Create an `upsert_binding` proposal and verify dry-run sample projections.
    let prop = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&admin),
            &[],
            Some(json!({
                "kind": "upsert_binding",
                "title": "Bind Chores Lite to household tasks",
                "summary": "Map chores.label onto tasks.title for list == Chores",
                "binding": {
                    "app_id": "chores-lite",
                    "app_collection": "chores",
                    "schema_version": 1,
                    "target_collection": "tasks",
                    "filter": "list == \"Chores\"",
                    "defaults": {"list": "Chores"},
                    "field_map": {"label": "title"}
                }
            })),
        )
        .await;
    assert_eq!(prop.status, StatusCode::OK, "{}", prop.body);
    let pid = prop.body["path"].as_str().unwrap().to_string();
    let samples = prop.body["preview"]["sample_projections"]
        .as_array()
        .unwrap();
    assert_eq!(samples.len(), 1, "{samples:?}");
    assert_eq!(samples[0]["projected"]["label"], "Take out bins");

    // Approve and verify the binding is live.
    let approved = hub
        .call("POST", &format!("/v1/{pid}:approve"), Some(&admin), &[], None)
        .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    assert_eq!(approved.body["state"], "applied");

    let listed = hub
        .call("GET", "/v1/chores", Some(&chores_token), &[], None)
        .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.body["results"][0]["label"], "Take out bins");

    // Revert and verify the newly created binding is removed.
    let reverted = hub
        .call("POST", &format!("/v1/{pid}:revert"), Some(&admin), &[], None)
        .await;
    assert_eq!(reverted.status, StatusCode::OK, "{}", reverted.body);
    assert_eq!(reverted.body["state"], "reverted");

    let bindings = hub
        .call(
            "GET",
            "/v1/bindings?app=chores-lite",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert!(bindings.body["results"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn unregistered_schema_version_cannot_bypass_binding_filter_on_rest_or_changes() {
    let (hub, admin) = TestHub::set_up().await;

    let reg = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "tasks",
                "type_name": "task",
                "id_prefix": "tk",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "list", "kind": "string", "required": false}
                ]
            })),
        )
        .await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);

    let chore = hub
        .call(
            "POST",
            "/v1/tasks",
            Some(&admin),
            &[],
            Some(json!({"title": "Vacuum", "list": "Chores"})),
        )
        .await;
    assert_eq!(chore.status, StatusCode::OK);
    let grocery = hub
        .call(
            "POST",
            "/v1/tasks",
            Some(&admin),
            &[],
            Some(json!({"title": "Secret Grocery", "list": "Groceries"})),
        )
        .await;
    assert_eq!(grocery.status, StatusCode::OK);
    let grocery_id = grocery.body["id"].as_str().unwrap().to_string();

    // Create an app with `tasks:write` and `people:read`, bound at v1 with a filter on `tasks`.
    let app = hub
        .call(
            "POST",
            "/v1/apps?id=scoped-tasks",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Scoped Tasks",
                "scopes": ["tasks:write", "people:read"]
            })),
        )
        .await;
    assert_eq!(app.status, StatusCode::OK);
    let bind = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "scoped-tasks",
                "app_collection": "tasks",
                "schema_version": 1,
                "target_collection": "tasks",
                "filter": "list == \"Chores\"",
                "defaults": {"list": "Chores"},
                "field_map": {}
            })),
        )
        .await;
    assert_eq!(bind.status, StatusCode::OK, "{}", bind.body);

    let tok = hub
        .call("POST", "/v1/apps/scoped-tasks:issueToken", Some(&admin), &[], None)
        .await;
    let token = tok.body["token"].as_str().unwrap().to_string();

    // Valid v1 header respects `binding.filter`.
    let v1_list = hub
        .call(
            "GET",
            "/v1/tasks",
            Some(&token),
            &[("x-homestead-schema-version", "1")],
            None,
        )
        .await;
    assert_eq!(v1_list.status, StatusCode::OK);
    assert_eq!(v1_list.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(v1_list.body["results"][0]["title"], "Vacuum");

    let v1_get_hidden = hub
        .call(
            "GET",
            &format!("/v1/tasks/{grocery_id}"),
            Some(&token),
            &[("x-homestead-schema-version", "1")],
            None,
        )
        .await;
    assert_eq!(v1_get_hidden.status, StatusCode::NOT_FOUND);

    // Unregistered `X-Homestead-Schema-Version: 99` MUST return 400 on REST, NEVER bypassing `binding.filter`!
    let bad_list = hub
        .call(
            "GET",
            "/v1/tasks",
            Some(&token),
            &[("x-homestead-schema-version", "99")],
            None,
        )
        .await;
    assert_eq!(bad_list.status, StatusCode::BAD_REQUEST, "{}", bad_list.body);

    let bad_get = hub
        .call(
            "GET",
            &format!("/v1/tasks/{grocery_id}"),
            Some(&token),
            &[("x-homestead-schema-version", "99")],
            None,
        )
        .await;
    assert_eq!(bad_get.status, StatusCode::BAD_REQUEST, "{}", bad_get.body);

    // `/v1/changes` with unregistered `X-Homestead-Schema-Version: 99` MUST NOT leak filtered `tasks`!
    let bad_changes = hub
        .call(
            "GET",
            "/v1/changes?since=0",
            Some(&token),
            &[("x-homestead-schema-version", "99")],
            None,
        )
        .await;
    assert_eq!(bad_changes.status, StatusCode::OK, "{}", bad_changes.body);
    let leaked_tasks: Vec<&Value> = bad_changes.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["path"].as_str().unwrap_or("").starts_with("tasks/"))
        .collect();
    assert!(
        leaked_tasks.is_empty(),
        "unregistered schema version leaked bound tasks via /v1/changes: {leaked_tasks:?}"
    );

    // Unbound collection (`people`) still works normally with direct passthrough.
    let people = hub
        .call(
            "GET",
            "/v1/people",
            Some(&token),
            &[("x-homestead-schema-version", "99")],
            None,
        )
        .await;
    assert_eq!(people.status, StatusCode::OK, "{}", people.body);
}

#[tokio::test]
async fn bundled_app_upgrade_preview_reports_schema_diff_and_additive_upgrade_preserves_v1() {
    let (hub, admin) = TestHub::set_up().await;

    let v1_coll = json!({
        "name": "pantry_items",
        "type_name": "pantry_item",
        "id_prefix": "pi",
        "fields": [
            {"name": "name", "kind": "string", "required": true}
        ]
    });
    install(
        &hub,
        &admin,
        bundle(
            "pantry",
            "1.0.0",
            json!({
                "display_name": "Pantry",
                "schema_version": 1,
                "collections": [v1_coll],
                "permissions": ["pantry_items:write"],
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>v1</h1>")],
        ),
    )
    .await;

    // Preview unchanged upgrade (1.0.1).
    let prev_unchanged = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(bundle(
                "pantry",
                "1.0.1",
                json!({
                    "display_name": "Pantry",
                    "schema_version": 1,
                    "collections": [v1_coll],
                    "permissions": ["pantry_items:write"],
                    "pages": {"entry": "index.html"},
                }),
                &[("index.html", "<h1>v1.0.1</h1>")],
            )),
        )
        .await;
    assert_eq!(prev_unchanged.status, StatusCode::OK, "{}", prev_unchanged.body);
    assert_eq!(prev_unchanged.body["schema_diff"]["tier"], "unchanged");

    // Preview additive upgrade (1.1.0, schema_version 2 adds optional `aisle`).
    let v2_coll = json!({
        "name": "pantry_items",
        "type_name": "pantry_item",
        "id_prefix": "pi",
        "fields": [
            {"name": "name", "kind": "string", "required": true},
            {"name": "aisle", "kind": "string", "required": false}
        ]
    });
    let v2_bundle = bundle(
        "pantry",
        "1.1.0",
        json!({
            "display_name": "Pantry",
            "schema_version": 2,
            "collections": [v2_coll],
            "permissions": ["pantry_items:write"],
            "pages": {"entry": "index.html"},
        }),
        &[("index.html", "<h1>v1.1.0</h1>")],
    );
    let prev_add = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(v2_bundle.clone()),
        )
        .await;
    assert_eq!(prev_add.status, StatusCode::OK, "{}", prev_add.body);
    assert_eq!(prev_add.body["schema_diff"]["tier"], "additive");

    // Preview breaking upgrade (2.0.0 removes `name` and adds required `label`).
    let prev_break = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(bundle(
                "pantry",
                "2.0.0",
                json!({
                    "display_name": "Pantry",
                    "schema_version": 2,
                    "collections": [{
                        "name": "pantry_items",
                        "type_name": "pantry_item",
                        "id_prefix": "pi",
                        "fields": [
                            {"name": "label", "kind": "string", "required": true}
                        ]
                    }],
                    "permissions": ["pantry_items:write"],
                    "pages": {"entry": "index.html"},
                }),
                &[("index.html", "<h1>v2</h1>")],
            )),
        )
        .await;
    assert_eq!(prev_break.status, StatusCode::OK, "{}", prev_break.body);
    assert_eq!(prev_break.body["schema_diff"]["tier"], "breaking");

    // Installing the additive v1.1.0 bundle merges `aisle` into `pantry_items` and preserves v1 binding!
    install(&hub, &admin, v2_bundle).await;
    let types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    let pantry_type = types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "pantry_items")
        .unwrap();
    assert!(pantry_type["fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "aisle"));

    let bindings = hub
        .call("GET", "/v1/bindings?app=pantry", Some(&admin), &[], None)
        .await;
    let bs = bindings.body["results"].as_array().unwrap();
    assert!(bs.iter().any(|b| b["schema_version"] == 1));
    assert!(bs.iter().any(|b| b["schema_version"] == 2));
}

#[tokio::test]
async fn reactive_bridge_links_actor_and_trigger_loop_protection() {
    let (hub, admin) = TestHub::set_up().await;

    // Register dynamic collections: meal_plans, grocery_items, secrets, ping, pong.
    for spec in [
        json!({
            "name": "meal_plans",
            "type_name": "meal_plan",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "ingredients", "kind": "array", "of": {"kind": "string"}}
            ]
        }),
        json!({
            "name": "grocery_items",
            "type_name": "grocery_item",
            "fields": [
                {"name": "name", "kind": "string", "required": true},
                {"name": "done", "kind": "bool"}
            ]
        }),
        json!({
            "name": "secrets",
            "type_name": "secret",
            "fields": [
                {"name": "note", "kind": "string", "required": true}
            ]
        }),
        json!({
            "name": "pings",
            "type_name": "ping",
            "fields": [
                {"name": "hop", "kind": "number", "required": true}
            ]
        }),
        json!({
            "name": "pongs",
            "type_name": "pong",
            "fields": [
                {"name": "hop", "kind": "number", "required": true}
            ]
        }),
    ] {
        let r = hub
            .call("POST", "/v1/types", Some(&admin), &[], Some(spec))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    // 1. Install least-privilege reactive Bridge app: meal_plans:read + grocery_items:write.
    let bridge_js = r#"
        function run(event) {
          const wanted = event.record.ingredients || [];
          const existingLinks = homestead.links.list(event.path, {
            relation: "generates",
            direction: "from",
          });
          const byName = {};
          const keptPaths = {};
          for (const lk of existingLinks) {
            const item = homestead.records.get(lk.to_path);
            byName[item.name] = lk.to_path;
          }
          for (const ing of wanted) {
            if (byName[ing]) {
              keptPaths[byName[ing]] = true;
            } else {
              const created = homestead.records.create("grocery_items", { name: ing, done: false });
              homestead.links.create(event.path, "generates", created.path);
              keptPaths[created.path] = true;
            }
          }
          // Remove links & grocery items for removed ingredients.
          for (const lk of existingLinks) {
            if (!keptPaths[lk.to_path]) {
              homestead.links.delete(event.path, "generates", lk.to_path);
              homestead.records.delete(lk.to_path);
            }
          }
          const finalLinks = homestead.links.list(event.path, {
            relation: "generates",
            direction: "from",
          });
          return {
            actor: event.actor,
            type: event.type,
            link_count: finalLinks.length,
            all_visible_links: homestead.links.list(event.path),
          };
        }
    "#;
    let bridge = bundle(
        "meal-grocery-bridge",
        "1.0.0",
        json!({
            "permissions": ["meal_plans:read", "grocery_items:write"],
            "handlers": [{
                "id": "sync",
                "file": "sync.js",
                "triggers": [{"collection": "meal_plans", "on": ["create", "update"]}]
            }]
        }),
        &[("sync.js", bridge_js)],
    );
    install(&hub, &admin, bridge).await;

    // Create a meal plan -> Bridge creates 2 linked grocery_items.
    let meal = hub
        .call(
            "POST",
            "/v1/meal_plans?id=mp1",
            Some(&admin),
            &[],
            Some(json!({"title": "Tacos", "ingredients": ["Tortillas", "Salsa"]})),
        )
        .await;
    assert_eq!(meal.status, StatusCode::OK, "{}", meal.body);

    let mut run_count = 0usize;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let runs = hub
            .call(
                "GET",
                "/v1/apps/meal-grocery-bridge/runs",
                Some(&admin),
                &[],
                None,
            )
            .await;
        let list = runs.body["results"].as_array().unwrap();
        if !list.is_empty() {
            run_count = list.len();
            assert_eq!(list[0]["status"], "succeeded", "{}", list[0]);
            assert!(
                list[0]["result"]["actor"]
                    .as_str()
                    .unwrap()
                    .starts_with("people/"),
                "expected event.actor to be people/..., got: {}",
                list[0]["result"]
            );
            assert_eq!(list[0]["result"]["link_count"], 2);
            break;
        }
    }
    assert_eq!(run_count, 1);

    let items = hub
        .call("GET", "/v1/grocery_items", Some(&admin), &[], None)
        .await;
    assert_eq!(items.body["results"].as_array().unwrap().len(), 2);

    // Create a secret record and link it directly in Store; Bridge (no secrets:read) must NOT see it.
    hub.call(
        "POST",
        "/v1/secrets?id=sec1",
        Some(&admin),
        &[],
        Some(json!({"note": "private"})),
    )
    .await;
    let secret_linker = bundle(
        "secret-linker",
        "1.0.0",
        json!({
            "permissions": ["meal_plans:read", "secrets:write"],
            "handlers": [{"id": "link", "file": "link.js"}]
        }),
        &[(
            "link.js",
            r#"function run() { return homestead.links.create("meal_plans/mp1", "secret_ref", "secrets/sec1"); }"#,
        )],
    );
    install(&hub, &admin, secret_linker).await;
    let sl = hub
        .call(
            "POST",
            "/v1/apps/secret-linker:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "link"})),
        )
        .await;
    assert_eq!(sl.status, StatusCode::OK, "{}", sl.body);
    assert_eq!(sl.body["status"], "succeeded", "{}", sl.body);

    // Update meal plan: keep "Salsa", drop "Tortillas", add "Avocado".
    let upd = hub
        .call(
            "PATCH",
            "/v1/meal_plans/mp1",
            Some(&admin),
            &[],
            Some(json!({"ingredients": ["Salsa", "Avocado"]})),
        )
        .await;
    assert_eq!(upd.status, StatusCode::OK, "{}", upd.body);

    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let runs = hub
            .call(
                "GET",
                "/v1/apps/meal-grocery-bridge/runs",
                Some(&admin),
                &[],
                None,
            )
            .await;
        let list = runs.body["results"].as_array().unwrap();
        if list.len() >= 2 {
            assert_eq!(list[0]["status"], "succeeded", "{}", list[0]);
            assert_eq!(list[0]["result"]["link_count"], 2);
            // Secret link must be filtered out of `all_visible_links`!
            let all_vis = list[0]["result"]["all_visible_links"].as_array().unwrap();
            assert_eq!(all_vis.len(), 2, "secret link must be hidden: {all_vis:?}");
            assert!(all_vis
                .iter()
                .all(|l| !l["to_path"].as_str().unwrap().starts_with("secrets/")));
            break;
        }
    }
    let items2 = hub
        .call("GET", "/v1/grocery_items", Some(&admin), &[], None)
        .await;
    let mut names: Vec<&str> = items2.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["Avocado", "Salsa"],
        "must update without duplicates and remove deleted ingredient"
    );

    // 2. Verify unauthorized app gets PermissionDenied on homestead.links.create & delete.
    let ro_app = bundle(
        "readonly-linker",
        "1.0.0",
        json!({
            "permissions": ["meal_plans:read", "grocery_items:read"],
            "handlers": [{"id": "try-link", "file": "try.js"}]
        }),
        &[(
            "try.js",
            r#"function run() {
              const g = homestead.records.list("grocery_items").results[0];
              homestead.links.create("meal_plans/mp1", "bad", g.path);
            }"#,
        )],
    );
    install(&hub, &admin, ro_app).await;
    let ro_run = hub
        .call(
            "POST",
            "/v1/apps/readonly-linker:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "try-link"})),
        )
        .await;
    assert_eq!(ro_run.status, StatusCode::OK, "{}", ro_run.body);
    assert_eq!(ro_run.body["status"], "failed", "{}", ro_run.body);
    assert!(
        ro_run.body["error"]
            .as_str()
            .unwrap()
            .contains("write or extend permission"),
        "{}",
        ro_run.body
    );

    // 3. Verify binding-projected homestead.links.{create, list, delete}.
    let bound_linker = bundle(
        "bound-linker",
        "1.0.0",
        json!({
            "permissions": ["my_meals:read", "my_groceries:write"],
            "collections": [
                {
                    "name": "my_meals",
                    "type_name": "my_meal",
                    "fields": [{"name": "title", "kind": "string", "required": true}]
                },
                {
                    "name": "my_groceries",
                    "type_name": "my_grocery",
                    "fields": [{"name": "name", "kind": "string", "required": true}]
                }
            ],
            "handlers": [{"id": "check", "file": "check.js"}]
        }),
        &[(
            "check.js",
            r#"function run() {
              const g = homestead.records.create("my_groceries", { name: "Lime" });
              const created = homestead.links.create("my_meals/mp1", "garnish", g.path);
              const listed = homestead.links.list("my_meals/mp1", { relation: "garnish", direction: "from" });
              const deleted = homestead.links.delete("my_meals/mp1", "garnish", g.path);
              const after = homestead.links.list("my_meals/mp1", { relation: "garnish", direction: "from" });
              return { created, listed, deleted, after };
            }"#,
        )],
    );
    let mut bound_linker = bound_linker;
    bound_linker["collection_resolutions"] = json!({
        "my_meals": {"mode": "bind_existing", "target_collection": "meal_plans"},
        "my_groceries": {"mode": "bind_existing", "target_collection": "grocery_items"}
    });
    install(&hub, &admin, bound_linker).await;
    let bl_run = hub
        .call(
            "POST",
            "/v1/apps/bound-linker:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "check"})),
        )
        .await;
    assert_eq!(bl_run.status, StatusCode::OK, "{}", bl_run.body);
    assert_eq!(bl_run.body["status"], "succeeded", "{}", bl_run.body);
    let listed = bl_run.body["result"]["listed"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["from_path"], "my_meals/mp1");
    assert!(listed[0]["to_path"]
        .as_str()
        .unwrap()
        .starts_with("my_groceries/"));
    assert_eq!(bl_run.body["result"]["after"].as_array().unwrap().len(), 0);

    // 4. Verify self-skip + cross-app loop protection at MAX_TRIGGER_DEPTH = 4.
    let bridge_a = bundle(
        "bridge-a",
        "1.0.0",
        json!({
            "permissions": ["pings:write", "pongs:write"],
            "handlers": [{
                "id": "on-ping",
                "file": "a.js",
                "triggers": [{"collection": "pings", "on": ["create", "update"]}]
            }]
        }),
        &[(
            "a.js",
            r#"function run(e) {
              // Also update own triggered collection to confirm self-skip doesn't re-trigger bridge-a!
              homestead.records.update(e.path, { hop: e.record.hop });
              homestead.records.create("pongs", { hop: e.record.hop + 1 });
              return { actor: e.actor, hop: e.record.hop };
            }"#,
        )],
    );
    let bridge_b = bundle(
        "bridge-b",
        "1.0.0",
        json!({
            "permissions": ["pings:write", "pongs:write"],
            "handlers": [{
                "id": "on-pong",
                "file": "b.js",
                "triggers": [{"collection": "pongs", "on": ["create", "update"]}]
            }]
        }),
        &[(
            "b.js",
            r#"function run(e) {
              homestead.records.create("pings", { hop: e.record.hop + 1 });
              return { actor: e.actor, hop: e.record.hop };
            }"#,
        )],
    );
    install(&hub, &admin, bridge_a).await;
    install(&hub, &admin, bridge_b).await;

    // Seed one ping at depth 0 -> depth 1 (bridge-a) -> depth 2 (bridge-b) -> depth 3 (bridge-a) -> depth 4 (bridge-b) -> STOP!
    let seed = hub
        .call(
            "POST",
            "/v1/pings?id=p0",
            Some(&admin),
            &[],
            Some(json!({"hop": 0})),
        )
        .await;
    assert_eq!(seed.status, StatusCode::OK, "{}", seed.body);

    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let ra = hub
            .call("GET", "/v1/apps/bridge-a/runs", Some(&admin), &[], None)
            .await;
        let rb = hub
            .call("GET", "/v1/apps/bridge-b/runs", Some(&admin), &[], None)
            .await;
        if ra.body["results"].as_array().unwrap().len() >= 2
            && rb.body["results"].as_array().unwrap().len() >= 2
        {
            break;
        }
    }
    // Wait extra time to prove the loop genuinely halted at MAX_TRIGGER_DEPTH = 4.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    let runs_a = hub
        .call("GET", "/v1/apps/bridge-a/runs", Some(&admin), &[], None)
        .await;
    let runs_b = hub
        .call("GET", "/v1/apps/bridge-b/runs", Some(&admin), &[], None)
        .await;
    let list_a = runs_a.body["results"].as_array().unwrap();
    let list_b = runs_b.body["results"].as_array().unwrap();
    assert_eq!(
        list_a.len(),
        2,
        "bridge-a must run exactly twice (depths 1 and 3): {list_a:?}"
    );
    assert_eq!(
        list_b.len(),
        2,
        "bridge-b must run exactly twice (depths 2 and 4): {list_b:?}"
    );
    // Verify actor propagation along the chain (runs are newest-first).
    assert_eq!(list_b[0]["result"]["actor"], "apps/bridge-a");
    assert_eq!(list_a[0]["result"]["actor"], "apps/bridge-b");
    assert_eq!(list_b[1]["result"]["actor"], "apps/bridge-a");
    assert!(list_a[1]["result"]["actor"]
        .as_str()
        .unwrap()
        .starts_with("people/"));
}

#[tokio::test]
async fn mcp_meshing_tools_list_suggest_propose_approve_and_permissions() {
    let (hub, admin) = TestHub::set_up().await;

    // Register household `tasks` collection and seed two records (one Chore, one Grocery).
    let reg = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "tasks",
                "type_name": "task",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "done", "kind": "bool"},
                    {"name": "list", "kind": "string"}
                ]
            })),
        )
        .await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);

    hub.call(
        "POST",
        "/v1/tasks?id=t1",
        Some(&admin),
        &[],
        Some(json!({"title": "Take out trash", "done": false, "list": "Chores"})),
    )
    .await;
    hub.call(
        "POST",
        "/v1/tasks?id=t2",
        Some(&admin),
        &[],
        Some(json!({"title": "Milk", "done": false, "list": "Groceries"})),
    )
    .await;

    // Preview installing `chores-lite`: Steward review must flag overlap with `tasks` + suggested field_map.
    let chores_bundle = bundle(
        "chores-lite",
        "1.0.0",
        json!({
            "display_name": "Chores Lite",
            "schema_version": 1,
            "permissions": ["chores:write"],
            "collections": [{
                "name": "chores",
                "type_name": "chore",
                "fields": [
                    {"name": "label", "kind": "string", "required": true},
                    {"name": "completed", "kind": "bool"},
                    {"name": "points", "kind": "number"}
                ]
            }],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Chores</h1>")],
    );
    let preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(chores_bundle.clone()),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    let review_notes = preview.body["review"].as_array().unwrap();
    assert!(
        review_notes.iter().any(|n| {
            let msg = n["message"].as_str().unwrap_or("");
            msg.contains("\"chores\"")
                && msg.contains("\"tasks\"")
                && msg.contains("\"label\":\"title\"")
        }),
        "previewInstall review must flag schema overlap with field_map: {review_notes:?}"
    );

    // Install `chores-lite` initially keeping its collection separate (`chores_lite_chores`).
    let mut separate_install = chores_bundle;
    separate_install["collection_resolutions"] = json!({
        "chores": {"mode": "create_separate", "target_name": "chores_lite_chores"}
    });
    install(&hub, &admin, separate_install).await;

    // Issue a token for `chores-lite` so we can verify live translation after approval.
    let tok_res = hub
        .call(
            "POST",
            "/v1/apps/chores-lite:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(tok_res.status, StatusCode::OK, "{}", tok_res.body);
    let chores_token = tok_res.body["token"].as_str().unwrap().to_string();

    // Before meshing, `chores-lite` sees 0 chores (it points at empty `chores_lite_chores`).
    let before = hub
        .call("GET", "/v1/chores", Some(&chores_token), &[], None)
        .await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.body);
    assert_eq!(before.body["results"].as_array().unwrap().len(), 0);

    // Create MCP agent with `schema:read` + `proposals:write`.
    let agent = hub
        .app(&admin, "mesher", &["schema:read", "proposals:write"])
        .await;

    // 1. `list_schemas`
    let (err, schemas) = tool(&hub, &agent, "list_schemas", json!({})).await;
    assert!(!err, "{schemas}");
    assert!(schemas["collections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "tasks"));
    assert!(schemas["app_schemas"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["app_id"] == "chores-lite"));
    assert!(schemas["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["app_id"] == "chores-lite" && b["target_collection"] == "chores_lite_chores"));

    // 2. `suggest_bindings` by `app_id` (skips its own `chores_lite_chores` and finds `tasks`!).
    let (err, sug) = tool(
        &hub,
        &agent,
        "suggest_bindings",
        json!({"app_id": "chores-lite"}),
    )
    .await;
    assert!(!err, "{sug}");
    let suggestions = sug["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{suggestions:?}");
    assert_eq!(suggestions[0]["app_collection"], "chores");
    assert_eq!(suggestions[0]["target_collection"], "tasks");
    assert_eq!(suggestions[0]["field_map"]["label"], "title");
    assert_eq!(suggestions[0]["field_map"]["completed"], "done");
    assert_eq!(
        suggestions[0]["field_map"]["points"],
        "ext.chores_lite.points"
    );

    // Also works by `source_collection` + `target_collection`.
    let (err, sug_pair) = tool(
        &hub,
        &agent,
        "suggest_bindings",
        json!({"source_collection": "chores_lite_chores", "target_collection": "tasks"}),
    )
    .await;
    assert!(!err, "{sug_pair}");
    assert_eq!(
        sug_pair["suggestions"][0]["target_collection"],
        "tasks"
    );

    // 3. `propose_binding` -> zero-read agent (`schema:read` + `proposals:write`
    //    only) MUST NOT see real household record samples in `preview.sample_projections`.
    let (err, prop) = tool(
        &hub,
        &agent,
        "propose_binding",
        json!({
            "title": "Share Chores Lite with Tasks",
            "summary": "Map chores onto household tasks filtered to list == Chores.",
            "binding": {
                "app_id": "chores-lite",
                "app_collection": "chores",
                "schema_version": 1,
                "target_collection": "tasks",
                "filter": "list == \"Chores\"",
                "defaults": {"list": "Chores"},
                "field_map": suggestions[0]["field_map"]
            }
        }),
    )
    .await;
    assert!(!err, "{prop}");
    assert_eq!(prop["kind"], "upsert_binding");
    assert_eq!(prop["state"], "open");
    assert_eq!(
        prop["preview"]["sample_projections"].as_array().unwrap().len(),
        0,
        "zero-read agent must not receive household records in sample_projections: {prop}"
    );

    let prop_id = prop["id"].as_str().unwrap();
    // Re-fetching the proposal as the zero-read proposer (REST and MCP) also returns [].
    let agent_get = hub
        .call(
            "GET",
            &format!("/v1/proposals/{prop_id}"),
            Some(&agent),
            &[],
            None,
        )
        .await;
    assert_eq!(agent_get.status, StatusCode::OK, "{}", agent_get.body);
    assert_eq!(
        agent_get.body["preview"]["sample_projections"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "zero-read agent GET /v1/proposals/{{id}} must not leak samples: {}",
        agent_get.body
    );
    let (err, agent_mcp_get) =
        tool(&hub, &agent, "get_proposal", json!({"id": prop_id})).await;
    assert!(!err, "{agent_mcp_get}");
    assert_eq!(
        agent_mcp_get["preview"]["sample_projections"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "zero-read agent MCP get_proposal must not leak samples: {agent_mcp_get}"
    );

    // Admin reviewing `GET /v1/proposals/{prop_id}` sees live projected `sample_projections`.
    let admin_get = hub
        .call(
            "GET",
            &format!("/v1/proposals/{prop_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(admin_get.status, StatusCode::OK, "{}", admin_get.body);
    let samples = admin_get.body["preview"]["sample_projections"]
        .as_array()
        .unwrap();
    assert_eq!(
        samples.len(),
        1,
        "only Chores task should appear in admin sample_projections: {samples:?}"
    );
    assert_eq!(samples[0]["source_path"], "tasks/t1");
    assert_eq!(samples[0]["projected"]["label"], "Take out trash");
    assert_eq!(samples[0]["projected"]["completed"], false);

    // 4. Admin approves Proposal -> binding activates immediately!
    let approve = hub
        .call(
            "POST",
            &format!("/v1/proposals/{prop_id}:approve"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(approve.status, StatusCode::OK, "{}", approve.body);
    assert_eq!(approve.body["state"], "applied");

    // `chores-lite` now reads the existing Chores task through the live binding...
    let after = hub
        .call("GET", "/v1/chores", Some(&chores_token), &[], None)
        .await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);
    let rows = after.body["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["label"], "Take out trash");
    assert_eq!(rows[0]["path"], "chores/t1");

    // ...and writes a new chore that lands in `tasks` with `list: "Chores"` and `ext.chores_lite.points`!
    let created = hub
        .call(
            "POST",
            "/v1/chores?id=ch-new",
            Some(&chores_token),
            &[],
            Some(json!({"label": "Wash dishes", "completed": false, "points": 10})),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let raw = hub
        .call("GET", "/v1/tasks/ch-new", Some(&admin), &[], None)
        .await;
    assert_eq!(raw.status, StatusCode::OK, "{}", raw.body);
    assert_eq!(raw.body["title"], "Wash dishes");
    assert_eq!(raw.body["list"], "Chores");
    assert_eq!(raw.body["ext"]["chores_lite"]["points"], 10);

    // 5. Permission enforcement on MCP meshing tools.
    let no_schema_agent = hub.app(&admin, "prop-only", &["proposals:write"]).await;
    let (err, msg) = tool(&hub, &no_schema_agent, "list_schemas", json!({})).await;
    assert!(err, "list_schemas must require schema:read: {msg}");
    assert!(msg.as_str().unwrap().contains("schema:read"), "{msg}");

    let (err, msg) = tool(
        &hub,
        &no_schema_agent,
        "suggest_bindings",
        json!({"app_id": "chores-lite"}),
    )
    .await;
    assert!(err, "suggest_bindings must require schema:read: {msg}");
    assert!(msg.as_str().unwrap().contains("schema:read"), "{msg}");

    let no_prop_agent = hub.app(&admin, "schema-only", &["schema:read"]).await;
    let (err, msg) = tool(
        &hub,
        &no_prop_agent,
        "propose_binding",
        json!({
            "app_id": "chores-lite",
            "app_collection": "chores",
            "target_collection": "tasks"
        }),
    )
    .await;
    assert!(err, "propose_binding must require proposals:write: {msg}");
}

#[tokio::test]
async fn upsert_binding_preview_enforces_read_and_owner_isolation() {
    use std::sync::Arc;

    let db_path = std::env::temp_dir().join(format!(
        "homestead-preview-isolation-{}.db",
        rand::random::<u64>()
    ));
    let raw_hub = Arc::new(
        Hub::new(
            Store::open(&db_path).unwrap(),
            Config {
                origin: ORIGIN.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let hub = TestHub(homestead_hub::router_shared(raw_hub.clone()));
    let setup = hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": SETUP_CODE,
                "homestead_name": "Ellis Homestead",
                "admin_id": "alex",
                "display_name": "Alex"
            })),
        )
        .await;
    assert_eq!(setup.status, StatusCode::OK, "{}", setup.body);
    let admin = setup.body["token"].as_str().unwrap().to_string();
    let _maya = hub.person(&admin, "maya", "member").await;
    let _bob = hub.person(&admin, "bob", "member").await;

    hub.register_types(&admin, &["tasks"]).await;

    // Seed one household task and two private personal tasks (Maya's and Bob's).
    for (id, title) in [
        ("t-house", "Shared chore"),
        ("t-maya", "Maya private diary task"),
        ("t-bob", "Bob secret medical note"),
    ] {
        let r = hub
            .call(
                "POST",
                &format!("/v1/tasks?id={id}"),
                Some(&admin),
                &[],
                Some(json!({
                    "title": title,
                    "done": false,
                    "list": "Chores"
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE records SET owner = 'people/maya' WHERE collection = 'tasks' AND id = 't-maya'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE records SET owner = 'people/bob' WHERE collection = 'tasks' AND id = 't-bob'",
            [],
        )
        .unwrap();
    }

    // Install target app `chores-lite` kept separate from `tasks`.
    let mut chores_bundle = bundle(
        "chores-lite",
        "1.0.0",
        json!({
            "display_name": "Chores Lite",
            "schema_version": 1,
            "collections": [{
                "name": "chores",
                "type_name": "chore",
                "id_prefix": "ch",
                "fields": [
                    {"name": "label", "kind": "string", "required": true},
                    {"name": "completed", "kind": "bool", "required": true}
                ]
            }],
            "permissions": ["chores:write"],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Chores</h1>")],
    );
    chores_bundle["collection_resolutions"] = json!({
        "chores": {"mode": "create_separate", "target_name": "chores_lite_chores"}
    });
    install(&hub, &admin, chores_bundle).await;

    // 1. Zero-read agent (`schema:read` + `proposals:write`): must NEVER see
    //    household tasks, private personal tasks, or `people` via `propose_binding`,
    //    `POST /v1/proposals`, `GET /v1/proposals`, `GET /v1/proposals/{id}`, or MCP `get_proposal`.
    let zero_read = hub
        .app(&admin, "zero-read", &["schema:read", "proposals:write"])
        .await;

    let (err, tasks_prop) = tool(
        &hub,
        &zero_read,
        "propose_binding",
        json!({
            "title": "Bind chores to all tasks",
            "binding": {
                "app_id": "chores-lite",
                "app_collection": "chores",
                "schema_version": 1,
                "target_collection": "tasks",
                "field_map": {"label": "title", "completed": "done"}
            }
        }),
    )
    .await;
    assert!(!err, "{tasks_prop}");
    assert_eq!(
        tasks_prop["preview"]["sample_projections"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "zero-read propose_binding leaked tasks: {tasks_prop}"
    );
    let tasks_pid = tasks_prop["id"].as_str().unwrap();

    // Also attempt targeting `people` directly via REST `POST /v1/proposals`.
    let people_prop = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&zero_read),
            &[],
            Some(json!({
                "kind": "upsert_binding",
                "title": "Probe people",
                "binding": {
                    "app_id": "chores-lite",
                    "app_collection": "chores",
                    "schema_version": 1,
                    "target_collection": "people",
                    "field_map": {"label": "display_name"}
                }
            })),
        )
        .await;
    assert_eq!(people_prop.status, StatusCode::OK, "{}", people_prop.body);
    assert_eq!(
        people_prop.body["preview"]["sample_projections"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "zero-read POST /v1/proposals leaked people: {}",
        people_prop.body
    );
    let people_pid = people_prop.body["id"].as_str().unwrap();

    // Verify GET /v1/proposals/{id}, GET /v1/proposals, and MCP get_proposal
    // all return empty `sample_projections` for the zero-read agent.
    for pid in [tasks_pid, people_pid] {
        let got = hub
            .call(
                "GET",
                &format!("/v1/proposals/{pid}"),
                Some(&zero_read),
                &[],
                None,
            )
            .await;
        assert_eq!(got.status, StatusCode::OK, "{}", got.body);
        assert_eq!(
            got.body["preview"]["sample_projections"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "zero-read GET /v1/proposals/{pid} leaked data: {}",
            got.body
        );
        let (err, mcp_got) = tool(&hub, &zero_read, "get_proposal", json!({"id": pid})).await;
        assert!(!err, "{mcp_got}");
        assert_eq!(
            mcp_got["preview"]["sample_projections"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "zero-read MCP get_proposal({pid}) leaked data: {mcp_got}"
        );
    }
    let listed = hub
        .call("GET", "/v1/proposals", Some(&zero_read), &[], None)
        .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    for p in listed.body["results"].as_array().unwrap() {
        assert_eq!(
            p["preview"]["sample_projections"].as_array().unwrap().len(),
            0,
            "zero-read GET /v1/proposals leaked data: {p}"
        );
    }

    // Admin sees full live samples for both proposals (all 3 tasks + household people).
    let admin_tasks = hub
        .call(
            "GET",
            &format!("/v1/proposals/{tasks_pid}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(admin_tasks.status, StatusCode::OK, "{}", admin_tasks.body);
    let admin_task_paths: Vec<&str> = admin_tasks.body["preview"]["sample_projections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["source_path"].as_str().unwrap())
        .collect();
    assert_eq!(admin_task_paths.len(), 3, "{admin_task_paths:?}");
    assert!(admin_task_paths.contains(&"tasks/t-house"));
    assert!(admin_task_paths.contains(&"tasks/t-maya"));
    assert!(admin_task_paths.contains(&"tasks/t-bob"));

    let admin_people = hub
        .call(
            "GET",
            &format!("/v1/proposals/{people_pid}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(admin_people.status, StatusCode::OK, "{}", admin_people.body);
    assert!(
        !admin_people.body["preview"]["sample_projections"]
            .as_array()
            .unwrap()
            .is_empty(),
        "admin should see people samples: {}",
        admin_people.body
    );

    // 2. Read-scoped non-admin app (`tasks:read` + `proposals:write`, NO personal grants):
    //    `visible_owners()` is `["household"]` -> sees ONLY `tasks/t-house`,
    //    NEVER `tasks/t-maya` or `tasks/t-bob`!
    let household_reader = hub
        .app(&admin, "reader-house", &["tasks:read", "proposals:write"])
        .await;
    let r_house = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&household_reader),
            &[],
            Some(json!({
                "kind": "upsert_binding",
                "title": "Household-scoped binding preview",
                "binding": {
                    "app_id": "chores-lite",
                    "app_collection": "chores",
                    "schema_version": 1,
                    "target_collection": "tasks",
                    "field_map": {"label": "title", "completed": "done"}
                }
            })),
        )
        .await;
    assert_eq!(r_house.status, StatusCode::OK, "{}", r_house.body);
    let house_paths: Vec<&str> = r_house.body["preview"]["sample_projections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["source_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        house_paths,
        vec!["tasks/t-house"],
        "household-only reader must not see personal tasks: {house_paths:?}"
    );

    // 3. Read-scoped non-admin app granted personal access to Maya ONLY:
    //    `visible_owners()` is `["household", "people/maya"]` -> sees `t-house`
    //    and `t-maya`, NEVER `t-bob`!
    let maya_reader = hub
        .app(&admin, "reader-maya", &["tasks:read", "proposals:write"])
        .await;
    raw_hub.store.grant_app("maya", "reader-maya").unwrap();

    let r_maya = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&maya_reader),
            &[],
            Some(json!({
                "kind": "upsert_binding",
                "title": "Maya-granted binding preview",
                "binding": {
                    "app_id": "chores-lite",
                    "app_collection": "chores",
                    "schema_version": 1,
                    "target_collection": "tasks",
                    "field_map": {"label": "title", "completed": "done"}
                }
            })),
        )
        .await;
    assert_eq!(r_maya.status, StatusCode::OK, "{}", r_maya.body);
    let maya_pid = r_maya.body["id"].as_str().unwrap();
    let maya_paths: Vec<&str> = r_maya.body["preview"]["sample_projections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["source_path"].as_str().unwrap())
        .collect();
    assert_eq!(maya_paths.len(), 2, "{maya_paths:?}");
    assert!(maya_paths.contains(&"tasks/t-house"));
    assert!(maya_paths.contains(&"tasks/t-maya"));
    assert!(
        !maya_paths.contains(&"tasks/t-bob"),
        "Maya-granted reader must never see Bob's private task: {maya_paths:?}"
    );

    // Re-fetching via GET /v1/proposals/{id} enforces the exact same owner filter.
    let r_maya_get = hub
        .call(
            "GET",
            &format!("/v1/proposals/{maya_pid}"),
            Some(&maya_reader),
            &[],
            None,
        )
        .await;
    assert_eq!(r_maya_get.status, StatusCode::OK, "{}", r_maya_get.body);
    let maya_get_paths: Vec<&str> = r_maya_get.body["preview"]["sample_projections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["source_path"].as_str().unwrap())
        .collect();
    assert_eq!(maya_get_paths.len(), 2, "{maya_get_paths:?}");
    assert!(!maya_get_paths.contains(&"tasks/t-bob"));

    drop(hub);
    drop(raw_hub);
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
}

#[tokio::test]
async fn sync_schema_blocks_unapproved_declined_agents_and_guests() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    let rogue_collection = json!({
        "name": "rogue_items",
        "type_name": "rogue_item",
        "id_prefix": "rg",
        "fields": [
            {"name": "secret", "kind": "string", "required": true}
        ]
    });
    let rogue_sync = json!({
        "schema_version": 1,
        "collections": [rogue_collection]
    });

    // Helper: assert `rogue_items` is absent from `/v1/types` and no
    // `schema_migration` proposals exist.
    let assert_clean = |types_body: &Value, props_body: &Value| {
        assert!(
            !types_body["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["name"] == "rogue_items"),
            "rogue_items must not be registered: {types_body}"
        );
        assert!(
            !props_body["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["kind"] == "schema_migration"),
            "unauthorized syncSchema must not create proposals: {props_body}"
        );
    };

    // -----------------------------------------------------------------------
    // 1. Pending connected OAuth app -> 403 Forbidden
    // -----------------------------------------------------------------------
    let pending_reg = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Pending Native App",
                "redirect_uris": ["app.pending:/oauth"],
                "schema_version": 1,
                "scopes": ["notes:write"],
                "collections": [{
                    "name": "notes",
                    "type_name": "note",
                    "id_prefix": "nt",
                    "fields": [{"name": "body", "kind": "string", "required": true}]
                }]
            })),
        )
        .await;
    assert_eq!(pending_reg.status, StatusCode::CREATED, "{}", pending_reg.body);
    let pending_cid = pending_reg.body["client_id"].as_str().unwrap().to_string();

    let (_req, pending_tokens) = connect_app_with_payload(
        &hub,
        &pending_cid,
        "app.pending:/oauth",
        "notes:write",
        &maya,
        json!({}),
    )
    .await;
    let pending_token = pending_tokens["access_token"].as_str().unwrap().to_string();

    let approvals = hub
        .call("GET", "/v1/app-approvals", Some(&admin), &[], None)
        .await;
    let pending_approval = approvals.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["client_id"] == pending_cid)
        .unwrap();
    assert_eq!(pending_approval["state"], "pending");
    let pending_key = pending_approval["app_key"].as_str().unwrap().to_string();

    let r_pending = hub
        .call(
            "POST",
            &format!("/v1/apps/{pending_key}:syncSchema"),
            Some(&pending_token),
            &[],
            Some(rogue_sync.clone()),
        )
        .await;
    assert_eq!(
        r_pending.status,
        StatusCode::FORBIDDEN,
        "pending connected app must not syncSchema: {}",
        r_pending.body
    );
    let types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    let props = hub
        .call("GET", "/v1/proposals", Some(&admin), &[], None)
        .await;
    assert_clean(&types.body, &props.body);

    // -----------------------------------------------------------------------
    // 2. Declined connected OAuth app -> 403 Forbidden
    // -----------------------------------------------------------------------
    let decline = hub
        .call(
            "POST",
            &format!("/v1/app-approvals/{pending_key}:decline"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(decline.status, StatusCode::OK, "{}", decline.body);
    assert_eq!(decline.body["state"], "declined");

    let r_declined = hub
        .call(
            "POST",
            &format!("/v1/apps/{pending_key}:syncSchema"),
            Some(&pending_token),
            &[],
            Some(rogue_sync.clone()),
        )
        .await;
    assert_eq!(
        r_declined.status,
        StatusCode::FORBIDDEN,
        "declined connected app must not syncSchema: {}",
        r_declined.body
    );
    let types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    let props = hub
        .call("GET", "/v1/proposals", Some(&admin), &[], None)
        .await;
    assert_clean(&types.body, &props.body);

    // -----------------------------------------------------------------------
    // 3. OAuth builder agent (`build` scope, `ag...`) -> 403 Forbidden
    // -----------------------------------------------------------------------
    let agent_reg = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "OAuth Builder Agent",
                "redirect_uris": ["http://127.0.0.1:9999/cb"]
            })),
        )
        .await;
    assert_eq!(agent_reg.status, StatusCode::CREATED, "{}", agent_reg.body);
    let agent_cid = agent_reg.body["client_id"].as_str().unwrap().to_string();

    let (_agent_req, agent_tokens) = connect_app_with_payload(
        &hub,
        &agent_cid,
        "http://127.0.0.1:9999/cb",
        "build",
        &admin,
        json!({}),
    )
    .await;
    let agent_token = agent_tokens["access_token"].as_str().unwrap().to_string();

    let conns = hub
        .call("GET", "/v1/agent-connections", Some(&admin), &[], None)
        .await;
    assert_eq!(conns.status, StatusCode::OK, "{}", conns.body);
    let agent_app_path = conns.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["client_name"] == "OAuth Builder Agent")
        .unwrap()["app"]
        .as_str()
        .unwrap()
        .to_string();
    let agent_app_id = agent_app_path.strip_prefix("apps/").unwrap();
    assert!(agent_app_id.starts_with("ag"), "{agent_app_id}");

    let r_agent = hub
        .call(
            "POST",
            &format!("/v1/apps/{agent_app_id}:syncSchema"),
            Some(&agent_token),
            &[],
            Some(rogue_sync.clone()),
        )
        .await;
    assert_eq!(
        r_agent.status,
        StatusCode::FORBIDDEN,
        "OAuth builder agent must not syncSchema: {}",
        r_agent.body
    );
    let types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    let props = hub
        .call("GET", "/v1/proposals", Some(&admin), &[], None)
        .await;
    assert_clean(&types.body, &props.body);

    // -----------------------------------------------------------------------
    // 4. Approved connected native app works for Member, then returns 403 once
    //    delegated person is demoted to Guest
    // -----------------------------------------------------------------------
    let bookmarks_v1 = json!({
        "name": "bookmarks",
        "type_name": "bookmark",
        "id_prefix": "bm",
        "fields": [
            {"name": "url", "kind": "string", "required": true}
        ]
    });
    let bookmarks_v2 = json!({
        "name": "bookmarks",
        "type_name": "bookmark",
        "id_prefix": "bm",
        "fields": [
            {"name": "url", "kind": "string", "required": true},
            {"name": "note", "kind": "string", "required": false}
        ]
    });
    let bookmarks_v3 = json!({
        "name": "bookmarks",
        "type_name": "bookmark",
        "id_prefix": "bm",
        "fields": [
            {"name": "url", "kind": "string", "required": true},
            {"name": "note", "kind": "string", "required": false},
            {"name": "pinned", "kind": "bool", "required": false}
        ]
    });

    let legit_reg = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Bookmark Companion",
                "redirect_uris": ["app.bookmarks:/oauth"],
                "schema_version": 1,
                "scopes": ["bookmarks:write"],
                "collections": [bookmarks_v1]
            })),
        )
        .await;
    assert_eq!(legit_reg.status, StatusCode::CREATED, "{}", legit_reg.body);
    let legit_cid = legit_reg.body["client_id"].as_str().unwrap().to_string();

    let (_legit_req, legit_tokens) = connect_app_with_payload(
        &hub,
        &legit_cid,
        "app.bookmarks:/oauth",
        "bookmarks:write",
        &maya,
        json!({}),
    )
    .await;
    let legit_token = legit_tokens["access_token"].as_str().unwrap().to_string();

    let approvals = hub
        .call("GET", "/v1/app-approvals", Some(&admin), &[], None)
        .await;
    let legit_key = approvals.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["client_id"] == legit_cid)
        .unwrap()["app_key"]
        .as_str()
        .unwrap()
        .to_string();

    // Admin approves `Bookmark Companion`.
    let approve = hub
        .call(
            "POST",
            &format!("/v1/app-approvals/{legit_key}:approve"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(approve.status, StatusCode::OK, "{}", approve.body);

    // Positive control: approved connected native app for non-Guest Member CAN sync additive v2!
    let r_legit = hub
        .call(
            "POST",
            &format!("/v1/apps/{legit_key}:syncSchema"),
            Some(&legit_token),
            &[],
            Some(json!({
                "schema_version": 2,
                "collections": [bookmarks_v2]
            })),
        )
        .await;
    assert_eq!(r_legit.status, StatusCode::OK, "{}", r_legit.body);
    assert_eq!(r_legit.body["status"], "applied");
    assert_eq!(r_legit.body["schema_version"], 2);

    // Now demote Maya to `Role::Guest` -> guest-delegated connected app token gets 403!
    let demote = hub
        .call(
            "PATCH",
            "/v1/people/maya",
            Some(&admin),
            &[],
            Some(json!({"role": "guest"})),
        )
        .await;
    assert_eq!(demote.status, StatusCode::OK, "{}", demote.body);

    let r_guest = hub
        .call(
            "POST",
            &format!("/v1/apps/{legit_key}:syncSchema"),
            Some(&legit_token),
            &[],
            Some(json!({
                "schema_version": 3,
                "collections": [bookmarks_v3, rogue_collection]
            })),
        )
        .await;
    assert_eq!(
        r_guest.status,
        StatusCode::FORBIDDEN,
        "guest-delegated connected app must not syncSchema: {}",
        r_guest.body
    );

    let types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    let props = hub
        .call("GET", "/v1/proposals", Some(&admin), &[], None)
        .await;
    assert_clean(&types.body, &props.body);
    let bm_type = types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "bookmarks")
        .unwrap();
    assert!(
        !bm_type["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == "pinned"),
        "guest-delegated syncSchema must not mutate bookmarks schema: {bm_type}"
    );
}

#[tokio::test]
async fn dynamic_sdk_typescript_and_ui_kit_served_on_app_origins_and_types_endpoint() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    let pantry_app = bundle(
        "pantry",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["pantry_items:write", "people:read"],
            "collections": [
                {
                    "name": "pantry_items",
                    "type_name": "pantry_item",
                    "description": "Items stocked in the kitchen",
                    "fields": [
                        {"name": "name", "kind": "string", "required": true, "description": "Item name"},
                        {"name": "aisle", "kind": "enum", "values": ["produce", "dairy", "bakery"]},
                        {"name": "quantity", "kind": "number"},
                        {"name": "stocked", "kind": "bool", "required": true},
                        {"name": "bought_time", "kind": "timestamp"},
                        {"name": "cost", "kind": "money"},
                        {"name": "added_by", "kind": "reference", "collection": "people"},
                        {
                            "name": "tags",
                            "kind": "array",
                            "of": {"kind": "enum", "values": ["organic", "sale"]}
                        },
                        {
                            "name": "details",
                            "kind": "object",
                            "fields": [
                                {"name": "brand", "kind": "string", "required": true},
                                {"name": "unit_price", "kind": "money"}
                            ]
                        }
                    ]
                }
            ],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Pantry</h1>")],
    );
    install(&hub, &admin, pantry_app).await;

    // 1. Dynamic `/_homestead/sdk.d.ts` on app origin contains base SDK + generated interfaces.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/sdk.d.ts")
            .header("host", "pantry.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/plain"));
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let sdk_dts = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec())
        .unwrap();
    assert!(sdk_dts.contains("listAll<"), "{sdk_dts}");
    assert!(sdk_dts.contains("watch<"), "{sdk_dts}");
    assert!(sdk_dts.contains("undelete("), "{sdk_dts}");
    assert!(sdk_dts.contains("downloadText("), "{sdk_dts}");
    assert!(sdk_dts.contains("actor: string"), "{sdk_dts}");
    assert!(sdk_dts.contains("links:"), "{sdk_dts}");
    assert!(sdk_dts.contains("/** Items stocked in the kitchen */"), "{sdk_dts}");
    assert!(
        sdk_dts.contains("export interface PantryItem extends Resource {"),
        "{sdk_dts}"
    );
    assert!(sdk_dts.contains("name: string;"), "{sdk_dts}");
    assert!(
        sdk_dts.contains("aisle?: \"produce\" | \"dairy\" | \"bakery\";"),
        "{sdk_dts}"
    );
    assert!(sdk_dts.contains("quantity?: number;"), "{sdk_dts}");
    assert!(sdk_dts.contains("stocked: boolean;"), "{sdk_dts}");
    assert!(sdk_dts.contains("bought_time?: string;"), "{sdk_dts}");
    assert!(sdk_dts.contains("cost?: Money;"), "{sdk_dts}");
    assert!(sdk_dts.contains("added_by?: string;"), "{sdk_dts}");
    assert!(
        sdk_dts.contains("tags?: (\"organic\" | \"sale\")[];"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("details?: { brand: string; unit_price?: Money; };"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("export interface Person extends Resource {"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("export interface CollectionRecordMap {"),
        "{sdk_dts}"
    );

    // 2. Alias `/_homestead/homestead.d.ts` serves the exact same dynamic response.
    let alias_res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/homestead.d.ts")
            .header("host", "pantry.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(alias_res.status(), StatusCode::OK);
    let alias_dts =
        String::from_utf8(alias_res.into_body().collect().await.unwrap().to_bytes().to_vec())
            .unwrap();
    assert_eq!(alias_dts, sdk_dts);

    // 3. Shared optional UI stylesheet `/_homestead/ui.css` on app origin.
    let css_res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/ui.css")
            .header("host", "pantry.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(css_res.status(), StatusCode::OK);
    assert!(css_res.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/css"));
    assert_eq!(css_res.headers()["x-content-type-options"], "nosniff");
    let ui_css = String::from_utf8(
        css_res
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    for needle in [
        "--ground: #F6F7F4",
        "--card: #FFFFFF",
        "--accent: #2f6f4e",
        "--line: #E2E5DF",
        "--ink: #1C2328",
        "--muted: #5A6470",
        ".hs-page",
        ".hs-card",
        ".hs-row",
        ".hs-stack",
        ".hs-btn",
        ".hs-btn-primary",
        ".hs-btn-danger",
        ".hs-field",
        ".hs-list",
        ".hs-empty",
        ".hs-pill",
        "min-height: 44px",
    ] {
        assert!(ui_css.contains(needle), "missing {needle} in ui.css");
    }

    // 4. `GET /v1/types:typescript` requires auth and returns live generated types.
    let unauth = raw(
        &hub,
        Request::builder()
            .uri("/v1/types:typescript")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let admin_ts = raw(
        &hub,
        Request::builder()
            .uri("/v1/types:typescript")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(admin_ts.status(), StatusCode::OK);
    assert!(admin_ts.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/plain"));
    let admin_ts_body = String::from_utf8(
        admin_ts
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(admin_ts_body.contains("export interface PantryItem extends Resource {"));
    assert!(admin_ts_body.contains("export interface Person extends Resource {"));

    let pantry_page = page_token(&hub, "pantry", &maya).await;
    let app_ts = raw(
        &hub,
        Request::builder()
            .uri("/v1/types:typescript")
            .header("authorization", format!("Bearer {pantry_page}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(app_ts.status(), StatusCode::OK);
    let app_ts_body = String::from_utf8(
        app_ts
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(app_ts_body.contains("export interface PantryItem extends Resource {"));
}

#[tokio::test]
async fn page_callable_publish_surface_enforces_permissions_and_boundaries() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;
    let _june = hub.person(&admin, "june", "guest").await;
    let blob_path = upload(&hub, &admin, b"family-photo").await;

    // App with blobs:read + declared surface.
    install(
        &hub,
        &admin,
        bundle(
            "announcer",
            "1.0.0",
            json!({
                "permissions": ["blobs:read", "people:read"],
                "pages": {"entry": "index.html"},
                "surfaces": [{"id": "card", "display_name": "Family Card", "page": "card.html"}]
            }),
            &[("index.html", "<h1>Announcer</h1>"), ("card.html", "<h1>Card</h1>")],
        ),
    )
    .await;

    // App WITHOUT blobs:read.
    install(
        &hub,
        &admin,
        bundle(
            "no-blobs",
            "1.0.0",
            json!({
                "permissions": ["people:read"],
                "pages": {"entry": "index.html"},
                "surfaces": [{"id": "card", "display_name": "No Blobs Card", "page": "card.html"}]
            }),
            &[("index.html", "<h1>No Blobs</h1>"), ("card.html", "<h1>Card</h1>")],
        ),
    )
    .await;

    let announcer_page = page_token(&hub, "announcer", &maya).await;
    let no_blobs_page = page_token(&hub, "no-blobs", &maya).await;
    let standalone_app_token = hub
        .call(
            "POST",
            "/v1/apps/announcer:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Authorized app page can publish a declared surface (with attached blob) and fetch it.
    let pub_res = hub
        .call(
            "POST",
            "/v1/apps/announcer:publishSurface",
            Some(&announcer_page),
            &[],
            Some(json!({
                "surface": "card",
                "people": ["people/june"],
                "data": {"headline": "Sunday dinner"},
                "files": [blob_path]
            })),
        )
        .await;
    assert_eq!(pub_res.status, StatusCode::OK, "{}", pub_res.body);
    let share_id = pub_res.body["id"].as_str().unwrap().to_string();
    assert!(pub_res.body["open_link"]
        .as_str()
        .unwrap()
        .contains(&share_id));

    let get_share = hub
        .call(
            "GET",
            &format!("/v1/shares/{share_id}"),
            Some(&announcer_page),
            &[],
            None,
        )
        .await;
    assert_eq!(get_share.status, StatusCode::OK, "{}", get_share.body);
    assert_eq!(get_share.body["id"], share_id);
    assert!(get_share.body["open_link"].as_str().is_some());
    assert!(get_share.body["responses"].is_array());

    // 2. Undeclared surface -> 400.
    let bad_surface = hub
        .call(
            "POST",
            "/v1/apps/announcer:publishSurface",
            Some(&announcer_page),
            &[],
            Some(json!({"surface": "unknown", "people": ["people/june"], "data": {}})),
        )
        .await;
    assert_eq!(bad_surface.status, StatusCode::BAD_REQUEST, "{}", bad_surface.body);

    // 3. App page WITHOUT blobs:read can publish text-only surface but gets 403 when attaching files.
    let ok_no_files = hub
        .call(
            "POST",
            "/v1/apps/no-blobs:publishSurface",
            Some(&no_blobs_page),
            &[],
            Some(json!({"surface": "card", "people": ["people/june"], "data": {"ok": true}})),
        )
        .await;
    assert_eq!(ok_no_files.status, StatusCode::OK, "{}", ok_no_files.body);

    let denied_files = hub
        .call(
            "POST",
            "/v1/apps/no-blobs:publishSurface",
            Some(&no_blobs_page),
            &[],
            Some(json!({
                "surface": "card",
                "people": ["people/june"],
                "data": {},
                "files": [blob_path]
            })),
        )
        .await;
    assert_eq!(denied_files.status, StatusCode::FORBIDDEN, "{}", denied_files.body);

    // 4. Cross-app calls and non-page callers (admin, standalone app token) are rejected with 403.
    for (uri, tok, payload) in [
        (
            "/v1/apps/no-blobs:publishSurface",
            announcer_page.as_str(),
            json!({"surface": "card", "people": ["people/june"], "data": {}}),
        ),
        (
            "/v1/apps/announcer:publishSurface",
            admin.as_str(),
            json!({"surface": "card", "people": ["people/june"], "data": {}}),
        ),
        (
            "/v1/apps/announcer:publishSurface",
            standalone_app_token.as_str(),
            json!({"surface": "card", "people": ["people/june"], "data": {}}),
        ),
    ] {
        let r = hub.call("POST", uri, Some(tok), &[], Some(payload)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}: {}", r.body);
    }
}

#[tokio::test]
async fn native_oauth_app_state_access_control() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    let register_native = |name: &str, uri: &str, coll: &str| {
        json!({
            "client_name": name,
            "redirect_uris": [uri],
            "schema_version": 1,
            "scopes": [format!("{coll}:write")],
            "collections": [{
                "name": coll,
                "type_name": format!("{coll}_item"),
                "fields": [{"name": "title", "kind": "string", "required": true}]
            }]
        })
    };

    // Register two native OAuth apps (App A and App B) for Maya.
    let reg_a = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(register_native("Native Alpha", "app.alpha:/oauth", "alpha_notes")),
        )
        .await;
    assert_eq!(reg_a.status, StatusCode::CREATED, "{}", reg_a.body);
    let cid_a = reg_a.body["client_id"].as_str().unwrap().to_string();
    let (_, tok_a_json) = connect_app_with_payload(
        &hub,
        &cid_a,
        "app.alpha:/oauth",
        "alpha_notes:write",
        &maya,
        json!({}),
    )
    .await;
    let tok_a = tok_a_json["access_token"].as_str().unwrap().to_string();

    let reg_b = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(register_native("Native Beta", "app.beta:/oauth", "beta_notes")),
        )
        .await;
    assert_eq!(reg_b.status, StatusCode::CREATED, "{}", reg_b.body);
    let cid_b = reg_b.body["client_id"].as_str().unwrap().to_string();
    let (_, tok_b_json) = connect_app_with_payload(
        &hub,
        &cid_b,
        "app.beta:/oauth",
        "beta_notes:write",
        &maya,
        json!({}),
    )
    .await;
    let tok_b = tok_b_json["access_token"].as_str().unwrap().to_string();

    let approvals = hub
        .call("GET", "/v1/app-approvals", Some(&admin), &[], None)
        .await;
    let key_for = |cid: &str| {
        approvals.body["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["client_id"] == cid)
            .unwrap()["app_key"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let key_a = key_for(&cid_a);
    let key_b = key_for(&cid_b);

    // 1. Pending (unapproved) native app cannot read or write its own state (403).
    let pending_get = hub
        .call("GET", &format!("/v1/apps/{key_a}/state"), Some(&tok_a), &[], None)
        .await;
    assert_eq!(pending_get.status, StatusCode::FORBIDDEN, "{}", pending_get.body);
    let pending_patch = hub
        .call(
            "PATCH",
            &format!("/v1/apps/{key_a}/state"),
            Some(&tok_a),
            &[],
            Some(json!({"values": {"x": 1}})),
        )
        .await;
    assert_eq!(pending_patch.status, StatusCode::FORBIDDEN, "{}", pending_patch.body);

    // 2. Approve both apps: App A can read and merge-patch its own state.
    for key in [&key_a, &key_b] {
        let r = hub
            .call(
                "POST",
                &format!("/v1/app-approvals/{key}:approve"),
                Some(&admin),
                &[],
                Some(json!({})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    let get_a = hub
        .call("GET", &format!("/v1/apps/{key_a}/state"), Some(&tok_a), &[], None)
        .await;
    assert_eq!(get_a.status, StatusCode::OK, "{}", get_a.body);
    assert_eq!(get_a.body["values"], json!({}));

    let patch_a = hub
        .call(
            "PATCH",
            &format!("/v1/apps/{key_a}/state"),
            Some(&tok_a),
            &[],
            Some(json!({"values": {"theme": "forest", "count": 2}})),
        )
        .await;
    assert_eq!(patch_a.status, StatusCode::OK, "{}", patch_a.body);
    assert_eq!(patch_a.body["values"], json!({"theme": "forest", "count": 2}));

    // 3. Cross-app access (App B -> App A's state) is rejected with 403.
    let cross_get = hub
        .call("GET", &format!("/v1/apps/{key_a}/state"), Some(&tok_b), &[], None)
        .await;
    assert_eq!(cross_get.status, StatusCode::FORBIDDEN, "{}", cross_get.body);
    let cross_patch = hub
        .call(
            "PATCH",
            &format!("/v1/apps/{key_a}/state"),
            Some(&tok_b),
            &[],
            Some(json!({"values": {"pwned": true}})),
        )
        .await;
    assert_eq!(cross_patch.status, StatusCode::FORBIDDEN, "{}", cross_patch.body);

    // 4. Demoting Maya to Guest blocks her native app token from reading/writing state (403).
    let demote = hub
        .call(
            "PATCH",
            "/v1/people/maya",
            Some(&admin),
            &[],
            Some(json!({"role": "guest"})),
        )
        .await;
    assert_eq!(demote.status, StatusCode::OK, "{}", demote.body);
    let guest_get = hub
        .call("GET", &format!("/v1/apps/{key_a}/state"), Some(&tok_a), &[], None)
        .await;
    assert_eq!(guest_get.status, StatusCode::FORBIDDEN, "{}", guest_get.body);
    let guest_patch = hub
        .call(
            "PATCH",
            &format!("/v1/apps/{key_a}/state"),
            Some(&tok_a),
            &[],
            Some(json!({"values": {"guest_edit": true}})),
        )
        .await;
    assert_eq!(guest_patch.status, StatusCode::FORBIDDEN, "{}", guest_patch.body);

    // 5. Admin querying a nonexistent app's state still gets 404.
    let missing = hub
        .call("GET", "/v1/apps/nonexistent-app/state", Some(&admin), &[], None)
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.body);
}

#[tokio::test]
async fn undo_app_changes_endpoint_lifecycle_and_permissions() {
    let (hub, admin) = TestHub::set_up().await;
    let member = hub.person(&admin, "maya", "member").await;

    // Register a dynamic `notes` collection and install a bundled app with `notes:write`.
    let notes_schema = json!({
        "name": "notes",
        "type_name": "note",
        "id_prefix": "nt",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "tag", "kind": "string"}
        ]
    });
    let app_bundle = bundle(
        "note-helper",
        "1.0.0",
        json!({
            "display_name": "Note Helper",
            "schema_version": 1,
            "collections": [notes_schema],
            "permissions": ["notes:write"],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Notes</h1>")],
    );
    let inst = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(app_bundle))
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    let tok_res = hub
        .call(
            "POST",
            "/v1/apps/note-helper:issueToken",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(tok_res.status, StatusCode::OK, "{}", tok_res.body);
    let app_tok = tok_res.body["token"].as_str().unwrap().to_string();

    // Household creates two original records.
    let r1 = hub
        .call(
            "POST",
            "/v1/notes?id=n1",
            Some(&admin),
            &[],
            Some(json!({"title": "Original One"})),
        )
        .await;
    assert_eq!(r1.status, StatusCode::OK, "{}", r1.body);
    let r2 = hub
        .call(
            "POST",
            "/v1/notes?id=n2",
            Some(&admin),
            &[],
            Some(json!({"title": "Original Two", "tag": "keep"})),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.body);

    // App modifies n1 (changing title, adding tag & ext), deletes n2, and creates n3.
    let upd = hub
        .call(
            "PATCH",
            "/v1/notes/n1",
            Some(&app_tok),
            &[],
            Some(json!({
                "title": "Overwritten by app",
                "tag": "added-by-app",
                "ext": {"note_helper": {"score": 99}}
            })),
        )
        .await;
    assert_eq!(upd.status, StatusCode::OK, "{}", upd.body);
    let del = hub
        .call("DELETE", "/v1/notes/n2", Some(&app_tok), &[], None)
        .await;
    assert_eq!(del.status, StatusCode::OK, "{}", del.body);
    let crt = hub
        .call(
            "POST",
            "/v1/notes?id=n3",
            Some(&app_tok),
            &[],
            Some(json!({"title": "Created by app"})),
        )
        .await;
    assert_eq!(crt.status, StatusCode::OK, "{}", crt.body);

    // Non-admin (member) and app token are forbidden (403).
    let member_try = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&member),
            &[],
            Some(json!({"dry_run": true})),
        )
        .await;
    assert_eq!(member_try.status, StatusCode::FORBIDDEN, "{}", member_try.body);
    let app_try = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&app_tok),
            &[],
            Some(json!({"dry_run": true})),
        )
        .await;
    assert_eq!(app_try.status, StatusCode::FORBIDDEN, "{}", app_try.body);

    // Malformed `since` returns 400.
    let bad_since = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            Some(json!({"since": "yesterday", "dry_run": true})),
        )
        .await;
    assert_eq!(bad_since.status, StatusCode::BAD_REQUEST, "{}", bad_since.body);

    // Dry-run previews affected records without mutating DB.
    let dry = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            Some(json!({"dry_run": true})),
        )
        .await;
    assert_eq!(dry.status, StatusCode::OK, "{}", dry.body);
    assert_eq!(dry.body["dry_run"], true);
    assert_eq!(dry.body["restored"], 2);
    assert_eq!(dry.body["deleted"], 1);
    let dry_records: Vec<&str> = dry.body["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(dry_records.contains(&"notes/n1"));
    assert!(dry_records.contains(&"notes/n2"));
    assert!(dry_records.contains(&"notes/n3"));

    // Confirm nothing changed during dry-run.
    let n1_still = hub.call("GET", "/v1/notes/n1", Some(&admin), &[], None).await;
    assert_eq!(n1_still.body["title"], "Overwritten by app");
    let n2_still = hub.call("GET", "/v1/notes/n2", Some(&admin), &[], None).await;
    assert!(n2_still.body["delete_time"].is_string());
    let n3_still = hub.call("GET", "/v1/notes/n3", Some(&admin), &[], None).await;
    assert!(n3_still.body.get("delete_time").is_none());

    // Execute undo with empty body (defaults to dry_run: false).
    let exec = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(exec.status, StatusCode::OK, "{}", exec.body);
    assert_eq!(exec.body["dry_run"], false);
    assert_eq!(exec.body["restored"], 2);
    assert_eq!(exec.body["deleted"], 1);

    // Verify n1 restored to exact pre-app state.
    let n1 = hub.call("GET", "/v1/notes/n1", Some(&admin), &[], None).await;
    assert_eq!(n1.status, StatusCode::OK);
    assert_eq!(n1.body["title"], "Original One");
    assert!(n1.body.get("tag").is_none(), "tag should be removed: {}", n1.body);
    assert!(n1.body.get("ext").is_none(), "ext should be removed: {}", n1.body);

    // Verify n2 undeleted and restored to exact pre-app state.
    let n2 = hub.call("GET", "/v1/notes/n2", Some(&admin), &[], None).await;
    assert_eq!(n2.status, StatusCode::OK);
    assert!(n2.body.get("delete_time").is_none());
    assert_eq!(n2.body["title"], "Original Two");
    assert_eq!(n2.body["tag"], "keep");

    // Verify n3 soft-deleted.
    let n3 = hub.call("GET", "/v1/notes/n3", Some(&admin), &[], None).await;
    assert_eq!(n3.status, StatusCode::OK);
    assert!(n3.body["delete_time"].is_string());

    // Verify undo mutations were recorded in `changes` (revisions) under admin actor.
    for id in ["n1", "n2", "n3"] {
        let revs = hub
            .call(
                "GET",
                &format!("/v1/notes/{id}/revisions"),
                Some(&admin),
                &[],
                None,
            )
            .await;
        assert_eq!(revs.status, StatusCode::OK, "{}", revs.body);
        assert_eq!(revs.body["results"][0]["actor"], "people/alex");
    }

    // Future `since` window matches nothing.
    let future = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            Some(json!({"since": "2099-01-01T00:00:00Z", "dry_run": true})),
        )
        .await;
    assert_eq!(future.status, StatusCode::OK, "{}", future.body);
    assert_eq!(future.body["restored"], 0);
    assert_eq!(future.body["deleted"], 0);
}

#[tokio::test]
async fn upgrade_preview_reports_added_permissions_and_collections() {
    let (hub, admin) = TestHub::set_up().await;

    let v1_bundle = bundle(
        "planner",
        "1.0.0",
        json!({
            "display_name": "Planner",
            "schema_version": 1,
            "collections": [{
                "name": "meals",
                "type_name": "meal",
                "id_prefix": "ml",
                "fields": [{"name": "title", "kind": "string", "required": true}]
            }],
            "permissions": ["meals:write"],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>v1</h1>")],
    );
    let inst = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(v1_bundle))
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    // Upgrade adds a new collection `recipes` and new permissions `recipes:write`, `people:read`.
    let v2_bundle = bundle(
        "planner",
        "1.1.0",
        json!({
            "display_name": "Planner",
            "schema_version": 2,
            "collections": [
                {
                    "name": "meals",
                    "type_name": "meal",
                    "id_prefix": "ml",
                    "fields": [{"name": "title", "kind": "string", "required": true}]
                },
                {
                    "name": "recipes",
                    "type_name": "recipe",
                    "id_prefix": "rp",
                    "fields": [{"name": "title", "kind": "string", "required": true}]
                }
            ],
            "permissions": ["meals:write", "recipes:write", "people:read"],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>v2</h1>")],
    );
    let prev = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(v2_bundle),
        )
        .await;
    assert_eq!(prev.status, StatusCode::OK, "{}", prev.body);
    assert_eq!(prev.body["current_version"], "1.0.0");
    assert_eq!(prev.body["new_scopes"], json!(["recipes:write", "people:read"]));
    assert_eq!(prev.body["added_collections"], json!(["people", "recipes"]));
    let review = prev.body["review"].as_array().unwrap();
    assert!(
        review.iter().any(|n| n["level"] == "warning"
            && n["message"].as_str().unwrap_or("").contains("new permissions")),
        "expected upgrade new permissions warning: {review:?}"
    );
    assert!(
        review.iter().any(|n| n["level"] == "warning"
            && n["message"]
                .as_str()
                .unwrap_or("")
                .contains("additional collections")),
        "expected upgrade additional collections warning: {review:?}"
    );
}

fn build_test_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    let mut tar = Vec::new();
    for &(path, data) in entries {
        let mut header = [0u8; 512];
        let pb = path.as_bytes();
        assert!(pb.len() <= 100);
        header[..pb.len()].copy_from_slice(pb);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let cksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(cksum.as_bytes());
        tar.extend_from_slice(&header);
        tar.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            tar.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }
    tar.extend(std::iter::repeat_n(0u8, 1024));
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&tar).unwrap();
    enc.finish().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_mock_remote_preview_install_tampered_rejection_updates_and_advisories() {
    use axum::extract::{Path as AxumPath, State as AxumState};
    use axum::routing::get;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    let commit_v1 = "9c3f1a8e4b2d0194f7a6c5e3b1d2a4f8c9e0b1a2";
    let commit_tampered = "1111111111111111111111111111111111111111";

    let recipes_manifest = serde_json::to_vec_pretty(&json!({
        "manifest_version": 1,
        "id": "family-recipes",
        "display_name": "Family Recipes",
        "version": "1.0.0",
        "description": "Collect and share favorite family recipes.",
        "schema_version": 1,
        "collections": [{
            "name": "recipes",
            "type_name": "recipe",
            "id_prefix": "rp",
            "description": "Household recipes",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "ingredients", "kind": "string"}
            ]
        }],
        "permissions": ["recipes:write"],
        "pages": {"entry": "index.html"}
    }))
    .unwrap();
    let recipes_html = b"<!doctype html><h1>Family Recipes</h1>".to_vec();
    let mut recipes_files = BTreeMap::new();
    recipes_files.insert("manifest.json".to_string(), recipes_manifest.clone());
    recipes_files.insert("index.html".to_string(), recipes_html.clone());
    let recipes_sha = homestead_core::steward::bundle_sha256(&recipes_files);

    let recipes_tarball = build_test_tar_gz(&[
        ("homestead-recipes-v1/manifest.json", &recipes_manifest),
        ("homestead-recipes-v1/index.html", &recipes_html),
    ]);
    let tampered_tarball = build_test_tar_gz(&[
        ("tampered-repo/manifest.json", &recipes_manifest),
        ("tampered-repo/index.html", b"<h1>TAMPERED</h1>"),
    ]);

    let initial_index = json!({
        "apps": [
            {
                "id": "family-recipes",
                "kind": "bundle",
                "display_name": "Family Recipes",
                "summary": "Collect and share favorite family recipes.",
                "author": "alice",
                "category": "kitchen",
                "tags": ["recipes", "cooking"],
                "version": "1.0.0",
                "source": {
                    "github": "alice/homestead-recipes",
                    "commit": commit_v1,
                    "path": "."
                },
                "bundle_sha256": recipes_sha,
                "permissions": ["recipes:write"],
                "collections": ["recipes"],
                "homepage": "https://github.com/alice/homestead-recipes"
            },
            {
                "id": "tampered-app",
                "kind": "bundle",
                "display_name": "Tampered App",
                "summary": "Archive does not match its declared SHA-256.",
                "author": "mallory",
                "category": "kitchen",
                "tags": [],
                "version": "1.0.0",
                "source": {
                    "github": "alice/homestead-recipes",
                    "commit": commit_tampered,
                    "path": "."
                },
                "bundle_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "permissions": ["recipes:write"],
                "collections": ["recipes"]
            },
            {
                "id": "chorely",
                "kind": "native",
                "display_name": "Chorely",
                "summary": "Phone chore tracker.",
                "author": "bob",
                "category": "family",
                "tags": ["chores"],
                "collections": ["chores"],
                "links": {
                    "ios": "https://apps.apple.com/example/chorely",
                    "homepage": "https://github.com/bob/chorely"
                }
            }
        ],
        "advisories": []
    });

    #[derive(Clone)]
    struct MockState {
        index: Arc<Mutex<Value>>,
        tarballs: Arc<BTreeMap<String, Vec<u8>>>,
    }
    let mut tarballs = BTreeMap::new();
    tarballs.insert(format!("{commit_v1}.tar.gz"), recipes_tarball);
    tarballs.insert(format!("{commit_tampered}.tar.gz"), tampered_tarball);
    let mock_state = MockState {
        index: Arc::new(Mutex::new(initial_index)),
        tarballs: Arc::new(tarballs),
    };
    let index_handle = mock_state.index.clone();

    let mock_router = axum::Router::new()
        .route(
            "/raw/{owner}/{repo}/main/registry/index.json",
            get(|AxumState(st): AxumState<MockState>| async move {
                let body = st.index.lock().unwrap().to_string();
                (StatusCode::OK, body)
            }),
        )
        .route(
            "/archive/{owner}/{repo}/{file}",
            get(
                |AxumState(st): AxumState<MockState>,
                 AxumPath((_owner, _repo, file)): AxumPath<(String, String, String)>| async move {
                    match st.tarballs.get(&file) {
                        Some(bytes) => (StatusCode::OK, bytes.clone()),
                        None => (StatusCode::NOT_FOUND, Vec::new()),
                    }
                },
            ),
        )
        .with_state(mock_state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_base = format!("http://127.0.0.1:{}", mock_addr.port());
    tokio::spawn(async move {
        axum::serve(listener, mock_router).await.unwrap();
    });

    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    store.put_setting("registry_api_base", &mock_base).unwrap();
    let hub_core = Hub::new(
        store,
        Config {
            origin: ORIGIN.into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let hub = TestHub(homestead_hub::router(hub_core));

    // Add a non-admin member to verify 403 enforcement on all registry endpoints.
    let maya = hub.person(&admin, "maya", "member").await;
    for (method, path, body) in [
        ("GET", "/v1/registry", None),
        ("POST", "/v1/registry/family-recipes:preview", Some(json!({}))),
        ("POST", "/v1/registry/family-recipes:install", Some(json!({}))),
        ("GET", "/v1/homestead/registry-settings", None),
        (
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(json!({"sources": ["rambleraptor/homestead2"]})),
        ),
    ] {
        let r = hub.call(method, path, Some(&maya), &[], body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path}: {}", r.body);
    }

    // Registry settings GET/PATCH validates owner/repo strings.
    let settings = hub
        .call("GET", "/v1/homestead/registry-settings", Some(&admin), &[], None)
        .await;
    assert_eq!(settings.status, StatusCode::OK);
    assert_eq!(settings.body["sources"], json!(["rambleraptor/homestead2"]));

    let bad = hub
        .call(
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(&admin),
            &[],
            Some(json!({"sources": ["../evil/repo"]})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.body);

    let updated = hub
        .call(
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(&admin),
            &[],
            Some(json!({"sources": ["alice/homestead-recipes"]})),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    assert_eq!(updated.body["sources"], json!(["alice/homestead-recipes"]));

    // Pre-register an overlapping `dishes` collection so preview returns overlap_suggestions.
    let reg_coll = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "dishes",
                "type_name": "dish",
                "id_prefix": "ds",
                "description": "Family recipes and dishes",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "ingredients", "kind": "string"}
                ]
            })),
        )
        .await;
    assert_eq!(reg_coll.status, StatusCode::OK, "{}", reg_coll.body);

    // GET /v1/registry fetches from the mock server.
    let reg = hub.call("GET", "/v1/registry", Some(&admin), &[], None).await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);
    assert_eq!(reg.body["offline"], false);
    assert_eq!(reg.body["apps"].as_array().unwrap().len(), 3);

    // Native apps cannot be previewed/installed as bundles.
    let native_prev = hub
        .call(
            "POST",
            "/v1/registry/chorely:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(native_prev.status, StatusCode::BAD_REQUEST, "{}", native_prev.body);

    // Tampered archive is rejected on both :preview and :install with 400.
    let tampered_prev = hub
        .call(
            "POST",
            "/v1/registry/tampered-app:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(tampered_prev.status, StatusCode::BAD_REQUEST, "{}", tampered_prev.body);
    assert!(
        tampered_prev.body["detail"]
            .as_str()
            .unwrap_or("")
            .contains("bundle_sha256 mismatch"),
        "{}",
        tampered_prev.body
    );
    let tampered_inst = hub
        .call(
            "POST",
            "/v1/registry/tampered-app:install",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(tampered_inst.status, StatusCode::BAD_REQUEST, "{}", tampered_inst.body);

    // Valid bundle :preview returns permissions, review, overlap_suggestions, and registry_entry.
    let prev = hub
        .call(
            "POST",
            "/v1/registry/family-recipes:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(prev.status, StatusCode::OK, "{}", prev.body);
    assert_eq!(prev.body["app"], "apps/family-recipes");
    assert_eq!(prev.body["version"], "1.0.0");
    assert_eq!(prev.body["registry_entry"]["bundle_sha256"], recipes_sha);
    assert!(
        prev.body["overlap_suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["app_collection"] == "recipes" && s["target_collection"] == "dishes"),
        "expected overlap suggestion with dishes: {}",
        prev.body
    );

    // Valid bundle :install succeeds (keeping its own `recipes` collection).
    let inst = hub
        .call(
            "POST",
            "/v1/registry/family-recipes:install",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);
    assert_eq!(inst.body["id"], "family-recipes");
    assert_eq!(inst.body["version"], "1.0.0");

    // Store a family record in `recipes` to verify advisories NEVER delete user data.
    let created_rec = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Grandma Chili", "ingredients": "beans, tomatoes"})),
        )
        .await;
    assert_eq!(created_rec.status, StatusCode::OK, "{}", created_rec.body);
    let recipe_path = created_rec.body["path"].as_str().unwrap().to_string();

    // Mock server now publishes v1.1.0 and an advisory for <1.1.0.
    {
        let mut idx = index_handle.lock().unwrap();
        idx["apps"][0]["version"] = json!("1.1.0");
        idx["advisories"] = json!([{
            "app_id": "family-recipes",
            "versions": ["<1.1.0"],
            "severity": "warning",
            "summary": "Version 1.0.0 has a bug when scaling fractions; update to 1.1.0."
        }]);
    }
    // Updating registry-settings clears the 15-minute cache immediately.
    let refresh = hub
        .call(
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(&admin),
            &[],
            Some(json!({"sources": ["alice/homestead-recipes"]})),
        )
        .await;
    assert_eq!(refresh.status, StatusCode::OK);

    let reg2 = hub.call("GET", "/v1/registry", Some(&admin), &[], None).await;
    assert_eq!(reg2.status, StatusCode::OK, "{}", reg2.body);
    let recipes_entry = reg2.body["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "family-recipes")
        .unwrap();
    assert_eq!(recipes_entry["installed_version"], "1.0.0");
    assert_eq!(recipes_entry["update_available"], true);
    assert_eq!(
        recipes_entry["advisory"]["summary"],
        "Version 1.0.0 has a bug when scaling fractions; update to 1.1.0."
    );

    // User's recipe record is completely untouched by the advisory and app was NOT auto-updated.
    let still_there = hub
        .call("GET", &format!("/v1/{recipe_path}"), Some(&admin), &[], None)
        .await;
    assert_eq!(still_there.status, StatusCode::OK, "{}", still_there.body);
    assert_eq!(still_there.body["title"], "Grandma Chili");
    let app_still_v1 = hub
        .call("GET", "/v1/apps/family-recipes", Some(&admin), &[], None)
        .await;
    assert_eq!(app_still_v1.body["version"], "1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_offline_fallback_serves_builtin_examples_when_unreachable() {
    // Bind and immediately drop a local port so connections fail fast.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);

    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    store
        .put_setting("registry_api_base", &format!("http://127.0.0.1:{dead_port}"))
        .unwrap();
    let hub_core = Hub::new(
        store,
        Config {
            origin: ORIGIN.into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let hub = TestHub(homestead_hub::router(hub_core));

    let reg = hub.call("GET", "/v1/registry", Some(&admin), &[], None).await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);
    assert_eq!(reg.body["offline"], true);
    let ids: Vec<&str> = reg.body["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"grocery-list"), "{ids:?}");
    assert!(ids.contains(&"receipt-tagger"), "{ids:?}");

    // Even offline, built-in in-repo apps preview and install cleanly with verified SHA-256.
    let prev = hub
        .call(
            "POST",
            "/v1/registry/grocery-list:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(prev.status, StatusCode::OK, "{}", prev.body);
    assert_eq!(prev.body["app"], "apps/grocery-list");

    let inst = hub
        .call(
            "POST",
            "/v1/registry/grocery-list:install",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);
    assert_eq!(inst.body["id"], "grocery-list");
}

#[tokio::test]
async fn agent_tasks_full_mcp_flow_dismiss_and_auth_boundaries() {
    let (hub, admin) = TestHub::set_up().await;
    let member = hub.person(&admin, "sam", "member").await;
    let guest = hub.person(&admin, "june", "guest").await;
    let plain_app = hub.app(&admin, "plain-app", &["people:read"]).await;
    let agent = hub
        .app(
            &admin,
            "claude-agent",
            &["schema:read", "sandboxes:write", "proposals:write"],
        )
        .await;

    // 1. Auth boundaries.
    let unauth_get = hub.call("GET", "/v1/agent-tasks", None, &[], None).await;
    assert_eq!(unauth_get.status, StatusCode::UNAUTHORIZED);
    let unauth_post = hub
        .call(
            "POST",
            "/v1/agent-tasks",
            None,
            &[],
            Some(json!({"kind": "build_app", "title": "Recipes"})),
        )
        .await;
    assert_eq!(unauth_post.status, StatusCode::UNAUTHORIZED);

    // Guest, plain app, and agent cannot POST /v1/agent-tasks.
    for tok in [&guest, &plain_app, &agent] {
        let r = hub
            .call(
                "POST",
                "/v1/agent-tasks",
                Some(tok),
                &[],
                Some(json!({"kind": "build_app", "title": "Not allowed"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    }

    // Member, guest, and plain app cannot GET /v1/agent-tasks.
    for tok in [&member, &guest, &plain_app] {
        let r = hub.call("GET", "/v1/agent-tasks", Some(tok), &[], None).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    }

    // 2. Member queues an app build task in plain English.
    let created = hub
        .call(
            "POST",
            "/v1/agent-tasks",
            Some(&member),
            &[],
            Some(json!({
                "kind": "build_app",
                "title": "Build a family recipe book",
                "detail": "Track ingredients, prep time, and family notes.",
                "context": {"idea": "recipes"}
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let task_id = created.body["id"].as_str().unwrap().to_string();
    assert!(task_id.starts_with("at"));
    assert_eq!(created.body["state"], "open");
    assert_eq!(created.body["created_by"], "people/sam");

    // Admin and connected build agent can both list tasks over HTTP.
    let admin_list = hub
        .call("GET", "/v1/agent-tasks?state=open", Some(&admin), &[], None)
        .await;
    assert_eq!(admin_list.status, StatusCode::OK, "{}", admin_list.body);
    assert_eq!(admin_list.body["agent_tasks"].as_array().unwrap().len(), 1);
    assert_eq!(admin_list.body["agent_tasks"][0]["id"], task_id);

    let agent_list_http = hub
        .call("GET", "/v1/agent-tasks", Some(&agent), &[], None)
        .await;
    assert_eq!(
        agent_list_http.status,
        StatusCode::OK,
        "{}",
        agent_list_http.body
    );
    assert_eq!(
        agent_list_http.body["agent_tasks"].as_array().unwrap().len(),
        1
    );

    // Non-admin member cannot dismiss.
    let member_dismiss = hub
        .call(
            "POST",
            &format!("/v1/agent-tasks/{task_id}:dismiss"),
            Some(&member),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(member_dismiss.status, StatusCode::FORBIDDEN);

    // 3. Full MCP flow: tools/list -> list_agent_tasks -> claim_agent_task -> propose_app -> complete_agent_task.
    let listed_tools = mcp(&hub, &agent, "tools/list", json!({})).await;
    let tool_names: Vec<&str> = listed_tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"list_agent_tasks"), "{tool_names:?}");
    assert!(tool_names.contains(&"claim_agent_task"), "{tool_names:?}");
    assert!(
        tool_names.contains(&"complete_agent_task"),
        "{tool_names:?}"
    );

    let (err, mcp_tasks) = tool(&hub, &agent, "list_agent_tasks", json!({})).await;
    assert!(!err, "{mcp_tasks}");
    assert_eq!(mcp_tasks["agent_tasks"].as_array().unwrap().len(), 1);
    assert_eq!(mcp_tasks["agent_tasks"][0]["id"], task_id);
    assert_eq!(mcp_tasks["agent_tasks"][0]["context"]["idea"], "recipes");

    let (err, claimed) = tool(&hub, &agent, "claim_agent_task", json!({"id": task_id})).await;
    assert!(!err, "{claimed}");
    assert_eq!(claimed["state"], "claimed");
    assert_eq!(claimed["claimed_by"], "apps/claude-agent");

    let manifest = json!({
        "manifest_version": 1,
        "id": "family-recipes",
        "display_name": "Family Recipes",
        "version": "1.0.0",
        "description": "Shared household recipe book",
        "schema_version": 1,
        "collections": [{
            "name": "recipes",
            "type_name": "recipe",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "prep_minutes", "kind": "number"}
            ]
        }],
        "permissions": ["recipes:write"],
        "pages": {"entry": "index.html"}
    });
    let (err, proposed) = tool(
        &hub,
        &agent,
        "propose_app",
        json!({
            "title": "Install Family Recipes",
            "summary": "Built from Sam's request.",
            "files": {
                "manifest.json": manifest.to_string(),
                "index.html": "<!doctype html><html><body><h1>Family Recipes</h1></body></html>"
            }
        }),
    )
    .await;
    assert!(!err, "{proposed}");
    let proposal_path = proposed["path"].as_str().unwrap().to_string();
    assert!(proposal_path.starts_with("proposals/"));

    let (err, completed) = tool(
        &hub,
        &agent,
        "complete_agent_task",
        json!({"id": task_id, "proposal": proposal_path}),
    )
    .await;
    assert!(!err, "{completed}");
    assert_eq!(completed["state"], "done");
    assert_eq!(completed["proposal"], proposal_path);

    let (err, open_after) = tool(&hub, &agent, "list_agent_tasks", json!({})).await;
    assert!(!err, "{open_after}");
    assert_eq!(open_after["agent_tasks"].as_array().unwrap().len(), 0);

    let (err, done_after) = tool(
        &hub,
        &agent,
        "list_agent_tasks",
        json!({"state": "done"}),
    )
    .await;
    assert!(!err, "{done_after}");
    assert_eq!(done_after["agent_tasks"].as_array().unwrap().len(), 1);
    assert_eq!(done_after["agent_tasks"][0]["proposal"], proposal_path);

    // 4. Admin creates a task with omitted detail/context and dismisses it.
    let task2 = hub
        .call(
            "POST",
            "/v1/agent-tasks",
            Some(&admin),
            &[],
            Some(json!({"kind": "mesh_schemas", "title": "Connect MealPlanner to GroceryGo"})),
        )
        .await;
    assert_eq!(task2.status, StatusCode::OK, "{}", task2.body);
    assert_eq!(task2.body["detail"], "");
    assert_eq!(task2.body["context"], json!({}));
    let task2_id = task2.body["id"].as_str().unwrap();

    let dismissed = hub
        .call(
            "POST",
            &format!("/v1/agent-tasks/{task2_id}:dismiss"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(dismissed.status, StatusCode::OK, "{}", dismissed.body);
    assert_eq!(dismissed.body["state"], "dismissed");
}

#[tokio::test]
async fn breaking_sync_schema_auto_queues_agent_task_without_duplicates() {
    use base64::Engine as _;
    let (hub, admin) = TestHub::set_up().await;

    // Install an app with schema v1.
    let manifest_v1 = json!({
        "manifest_version": 1,
        "id": "pantry-pal",
        "display_name": "Pantry Pal",
        "version": "1.0.0",
        "description": "Tracks pantry inventory",
        "schema_version": 1,
        "collections": [{
            "name": "pantry_items",
            "type_name": "pantry_item",
            "fields": [
                {"name": "name", "kind": "string", "required": true},
                {"name": "count", "kind": "number"}
            ]
        }],
        "permissions": ["pantry_items:write"],
        "pages": {"entry": "index.html"}
    });
    let files = json!({
        "manifest.json": base64::engine::general_purpose::STANDARD.encode(manifest_v1.to_string()),
        "index.html": base64::engine::general_purpose::STANDARD.encode("<!doctype html><html><body>Pantry</body></html>")
    });
    let inst = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(json!({"files": files})),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    let tok_res = hub
        .call(
            "POST",
            "/v1/apps/pantry-pal:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await;
    let app_token = tok_res.body["token"].as_str().unwrap().to_string();

    // Submit a Tier 2 breaking schema change (changing `count` from integer to string).
    let breaking_body = json!({
        "schema_version": 2,
        "collections": [{
            "name": "pantry_items",
            "type_name": "pantry_item",
            "fields": [
                {"name": "name", "kind": "string", "required": true},
                {"name": "count", "kind": "string"}
            ]
        }]
    });
    let sync1 = hub
        .call(
            "POST",
            "/v1/apps/pantry-pal:syncSchema",
            Some(&app_token),
            &[],
            Some(breaking_body.clone()),
        )
        .await;
    assert_eq!(sync1.status, StatusCode::OK, "{}", sync1.body);
    assert_eq!(sync1.body["status"], "pending_approval");
    let proposal_path = sync1.body["proposal"].as_str().unwrap().to_string();

    // Verify an open `schema_migration` task was queued automatically.
    let tasks1 = hub
        .call("GET", "/v1/agent-tasks?state=open", Some(&admin), &[], None)
        .await;
    assert_eq!(tasks1.status, StatusCode::OK, "{}", tasks1.body);
    let list1 = tasks1.body["agent_tasks"].as_array().unwrap();
    assert_eq!(list1.len(), 1, "{list1:?}");
    assert_eq!(list1[0]["kind"], "schema_migration");
    assert_eq!(list1[0]["context"]["app_id"], "pantry-pal");
    assert_eq!(list1[0]["context"]["schema_version"], 2);
    assert_eq!(list1[0]["context"]["proposal"], proposal_path);
    assert!(!list1[0]["context"]["changes"].as_array().unwrap().is_empty());

    // Retrying the same breaking :syncSchema reuses the open proposal and does NOT duplicate the task.
    let sync2 = hub
        .call(
            "POST",
            "/v1/apps/pantry-pal:syncSchema",
            Some(&app_token),
            &[],
            Some(breaking_body),
        )
        .await;
    assert_eq!(sync2.status, StatusCode::OK, "{}", sync2.body);
    assert_eq!(sync2.body["status"], "pending_approval");
    assert_eq!(sync2.body["proposal"], proposal_path);

    let tasks2 = hub
        .call("GET", "/v1/agent-tasks?state=open", Some(&admin), &[], None)
        .await;
    assert_eq!(tasks2.body["agent_tasks"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn steward_models_detects_local_ollama_and_lmstudio_and_handles_offline_and_auth() {
    use axum::routing::get;
    use axum::Router;

    // 1. Start mock local Ollama and LM Studio servers on ephemeral loopback ports.
    let ollama_app = Router::new().route(
        "/api/tags",
        get(|| async {
            axum::Json(json!({
                "models": [
                    {"name": "llama3.2:latest"},
                    {"name": "qwen2.5:7b"}
                ]
            }))
        }),
    );
    let ollama_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ollama_addr = ollama_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(ollama_listener, ollama_app).await;
    });

    let lmstudio_app = Router::new().route(
        "/v1/models",
        get(|| async {
            axum::Json(json!({
                "data": [
                    {"id": "gemma-2-9b-it"}
                ]
            }))
        }),
    );
    let lmstudio_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let lmstudio_addr = lmstudio_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(lmstudio_listener, lmstudio_app).await;
    });

    let ollama_url = format!("http://127.0.0.1:{}", ollama_addr.port());
    let lmstudio_url = format!("http://127.0.0.1:{}", lmstudio_addr.port());

    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    store
        .put_setting("steward_ollama_base", &ollama_url)
        .unwrap();
    store
        .put_setting("steward_lmstudio_base", &lmstudio_url)
        .unwrap();
    let hub_core = Hub::new(
        store,
        Config {
            origin: ORIGIN.into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let hub = TestHub(homestead_hub::router(hub_core));

    // Auth checks: 401 unauth, 403 non-admin member.
    let unauth = hub
        .call("GET", "/v1/homestead/steward-models", None, &[], None)
        .await;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    let member = hub.person(&admin, "sam", "member").await;
    let member_res = hub
        .call(
            "GET",
            "/v1/homestead/steward-models",
            Some(&member),
            &[],
            None,
        )
        .await;
    assert_eq!(member_res.status, StatusCode::FORBIDDEN);

    // Admin discovers both local providers cleanly.
    let res = hub
        .call(
            "GET",
            "/v1/homestead/steward-models",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let providers = res.body["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 2, "{providers:?}");
    assert_eq!(providers[0]["name"], "Ollama");
    assert_eq!(providers[0]["url"], ollama_url);
    assert_eq!(
        providers[0]["models"],
        json!(["llama3.2:latest", "qwen2.5:7b"])
    );
    assert_eq!(providers[1]["name"], "LM Studio");
    assert_eq!(providers[1]["url"], lmstudio_url);
    assert_eq!(providers[1]["models"], json!(["gemma-2-9b-it"]));

    // Saving a detected local model into steward-settings succeeds.
    let saved = hub
        .call(
            "PATCH",
            "/v1/homestead/steward-settings",
            Some(&admin),
            &[],
            Some(json!({
                "enabled": true,
                "model": {
                    "where": "this-computer",
                    "url": ollama_url,
                    "name": "llama3.2:latest"
                }
            })),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(saved.body["model"]["where"], "this-computer");
    assert_eq!(saved.body["model"]["name"], "llama3.2:latest");

    // 2. Unreachable loopback ports & non-loopback URLs return empty providers cleanly (no hang).
    let dead1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port1 = dead1.local_addr().unwrap().port();
    drop(dead1);

    let store2 = Store::open_in_memory().unwrap();
    let admin2 = store2
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    store2
        .put_setting(
            "steward_ollama_base",
            &format!("http://127.0.0.1:{dead_port1}"),
        )
        .unwrap();
    // Non-loopback host must be ignored without touching the network.
    store2
        .put_setting("steward_lmstudio_base", "http://example.com:1234")
        .unwrap();
    let hub_core2 = Hub::new(
        store2,
        Config {
            origin: ORIGIN.into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let hub2 = TestHub(homestead_hub::router(hub_core2));

    let empty = hub2
        .call(
            "GET",
            "/v1/homestead/steward-models",
            Some(&admin2),
            &[],
            None,
        )
        .await;
    assert_eq!(empty.status, StatusCode::OK, "{}", empty.body);
    assert_eq!(empty.body, json!({"providers": []}));
}

#[tokio::test]
async fn backup_settings_suggested_folders_leaf_dir_creation_and_keep_validation() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    // Auth boundaries on backup-settings.
    assert_eq!(
        hub.call("GET", "/v1/homestead/backup-settings", None, &[], None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        hub.call("GET", "/v1/homestead/backup-settings", Some(&maya), &[], None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // GET /v1/homestead/backup-settings returns suggested_folders array.
    let res = hub
        .call("GET", "/v1/homestead/backup-settings", Some(&admin), &[], None)
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(
        res.body["suggested_folders"].is_array(),
        "suggested_folders must be an array: {}",
        res.body
    );

    // PATCH with non-existent leaf dir whose parent exists creates the leaf dir.
    let parent = std::env::temp_dir().join(format!(
        "homestead-cloud-parent-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&parent).unwrap();
    let leaf = parent.join("Homestead Backups");
    assert!(!leaf.exists());

    let patched = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({
                "folder": leaf.to_string_lossy(),
                "enabled": true,
                "keep": 7
            })),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
    assert!(leaf.is_dir(), "leaf directory must be created on save");
    assert_eq!(patched.body["folder"], leaf.to_string_lossy().as_ref());
    assert_eq!(patched.body["keep"], 7);
    assert!(patched.body["suggested_folders"].is_array());

    // Relative paths and paths with missing parent are still rejected with 400.
    let rel = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"folder": "relative/Homestead Backups"})),
        )
        .await;
    assert_eq!(rel.status, StatusCode::BAD_REQUEST, "{}", rel.body);

    let missing_grandparent = parent.join("does-not-exist").join("Homestead Backups");
    let bad_parent = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"folder": missing_grandparent.to_string_lossy()})),
        )
        .await;
    assert_eq!(bad_parent.status, StatusCode::BAD_REQUEST, "{}", bad_parent.body);

    // Negative, zero, out-of-range, and non-integer `keep` values must be rejected with 400.
    for bad_keep in [
        json!(-1),
        json!(0),
        json!(366),
        json!(1.5),
        json!("14"),
        json!(true),
    ] {
        let r = hub
            .call(
                "PATCH",
                "/v1/homestead/backup-settings",
                Some(&admin),
                &[],
                Some(json!({"keep": bad_keep})),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "keep={bad_keep} must return 400, got {}: {}",
            r.status,
            r.body
        );
    }

    let _ = std::fs::remove_dir_all(&parent);
}

#[tokio::test]
async fn verify_backup_endpoint_handles_missing_valid_wrong_key_corrupted_and_auth() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    // Auth boundaries: 401 unauthenticated, 403 non-admin.
    assert_eq!(
        hub.call("POST", "/v1/homestead:verifyBackup", None, &[], Some(json!({})))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        hub.call("POST", "/v1/homestead:verifyBackup", Some(&maya), &[], Some(json!({})))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // Point backups at an isolated empty temp directory.
    let backup_dir = std::env::temp_dir().join(format!(
        "homestead-verify-test-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&backup_dir).unwrap();
    let set_dir = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"folder": backup_dir.to_string_lossy(), "enabled": true})),
        )
        .await;
    assert_eq!(set_dir.status, StatusCode::OK, "{}", set_dir.body);

    // 1. Missing backup returns 200 OK with ok=false (never 500).
    let missing = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], None)
        .await;
    assert_eq!(missing.status, StatusCode::OK, "{}", missing.body);
    assert_eq!(missing.body["ok"], false);
    assert_eq!(missing.body["backup_name"], "");
    assert_eq!(missing.body["size_bytes"], 0);
    assert_eq!(missing.body["decrypted_ok"], false);

    // 2. Create recovery key and take a real backup.
    let key = hub
        .call("POST", "/v1/homestead:createRecoveryKey", Some(&admin), &[], Some(json!({})))
        .await
        .body["recovery_key"]
        .as_str()
        .unwrap()
        .to_string();
    let made = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let backup_name = made.body["name"].as_str().unwrap().to_string();

    // Add a person AFTER the backup so we can prove :verifyBackup never touches live DB.
    let _post_backup = hub.person(&admin, "june", "member").await;

    // 3. Header-only verify (no recovery_key): ok=true, decrypted_ok=false.
    let header_only = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(header_only.status, StatusCode::OK, "{}", header_only.body);
    assert_eq!(header_only.body["ok"], true);
    assert_eq!(header_only.body["backup_name"], backup_name);
    assert!(header_only.body["size_bytes"].as_u64().unwrap() > 0);
    assert_eq!(header_only.body["decrypted_ok"], false);

    // 4. Full verify with right recovery_key: ok=true, decrypted_ok=true, live DB untouched.
    let full = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": key})),
        )
        .await;
    assert_eq!(full.status, StatusCode::OK, "{}", full.body);
    assert_eq!(full.body["ok"], true);
    assert_eq!(full.body["backup_name"], backup_name);
    assert!(full.body["size_bytes"].as_u64().unwrap() > 0);
    assert_eq!(full.body["decrypted_ok"], true);

    // Confirm post-backup person `june` still exists in live DB.
    let june_res = hub
        .call("GET", "/v1/people/june", Some(&admin), &[], None)
        .await;
    assert_eq!(june_res.status, StatusCode::OK, "{}", june_res.body);

    // 5. Wrong recovery_key returns 200 OK with ok=false, decrypted_ok=false.
    let wrong = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG-HHHH"})),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::OK, "{}", wrong.body);
    assert_eq!(wrong.body["ok"], false);
    assert_eq!(wrong.body["backup_name"], backup_name);
    assert_eq!(wrong.body["decrypted_ok"], false);

    // 6. Truncated ciphertext fails full verification cleanly (200 OK, ok=false).
    let backup_path = backup_dir.join(&backup_name);
    let original = std::fs::read(&backup_path).unwrap();
    let truncated = &original[..original.len().saturating_sub(32)];
    std::fs::write(&backup_path, truncated).unwrap();

    let trunc_res = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": key})),
        )
        .await;
    assert_eq!(trunc_res.status, StatusCode::OK, "{}", trunc_res.body);
    assert_eq!(trunc_res.body["ok"], false);
    assert_eq!(trunc_res.body["decrypted_ok"], false);

    // 7. Corrupted header fails even header-only verification cleanly (200 OK, ok=false).
    std::fs::write(&backup_path, b"NOT-A-VALID-BACKUP-FILE").unwrap();
    let corrupt_res = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(corrupt_res.status, StatusCode::OK, "{}", corrupt_res.body);
    assert_eq!(corrupt_res.body["ok"], false);
    assert_eq!(corrupt_res.body["backup_name"], backup_name);
    assert_eq!(corrupt_res.body["decrypted_ok"], false);

    let _ = std::fs::remove_dir_all(&backup_dir);
}

#[tokio::test]
async fn homestead_personalization_validation_persistence_and_dynamic_pwa_branding() {
    let dir = std::env::temp_dir().join(format!(
        "homestead-personalization-test-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("homestead.db");

    let store = Store::open(&db_path).unwrap();
    let hub = TestHub(homestead_hub::router(
        Hub::new(
            store,
            Config {
                origin: ORIGIN.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    ));
    let admin = hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": SETUP_CODE,
                "homestead_name": "Maple Home",
                "admin_id": "alex",
                "display_name": "Alex"
            })),
        )
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Defaults exposed publicly on GET /v1/homestead.
    let initial = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(initial.status, StatusCode::OK, "{}", initial.body);
    assert_eq!(initial.body["emblem"], "🏡");
    assert_eq!(initial.body["accent_color"], "#2f6f4e");

    // 2. Auth enforcement on PATCH /v1/homestead (401 unauth, 403 non-admin member).
    let unauth = hub
        .call(
            "PATCH",
            "/v1/homestead",
            None,
            &[],
            Some(json!({"emblem": "🌲"})),
        )
        .await;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    let june = hub.person(&admin, "june", "member").await;
    let member_patch = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&june),
            &[],
            Some(json!({"emblem": "🌲"})),
        )
        .await;
    assert_eq!(member_patch.status, StatusCode::FORBIDDEN);

    // 3. Valid update (including uppercase hex normalization).
    let updated = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Sunny Hollow",
                "emblem": "☀️",
                "accent_color": "#B85437"
            })),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    assert_eq!(updated.body["display_name"], "Sunny Hollow");
    assert_eq!(updated.body["emblem"], "☀️");
    assert_eq!(updated.body["accent_color"], "#b85437");

    // 4. Reject invalid hex, non-curated emblems, injection payloads, and non-strings (400).
    for bad in [
        json!({"accent_color": "#ff00ff"}),
        json!({"accent_color": "red"}),
        json!({"accent_color": "\"><script>alert(1)</script>"}),
        json!({"accent_color": 123}),
        json!({"emblem": "<svg onload=alert(1)>"}),
        json!({"emblem": ""}),
        json!({"emblem": "🚀"}),
        json!({"emblem": 42}),
        // Partial invalid payload must not overwrite valid fields either.
        json!({"display_name": "Should Not Persist", "accent_color": "#000000"}),
    ] {
        let r = hub
            .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(bad.clone()))
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad}, got {} {}",
            r.status,
            r.body
        );
    }
    let unchanged = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(unchanged.body["display_name"], "Sunny Hollow");
    assert_eq!(unchanged.body["emblem"], "☀️");
    assert_eq!(unchanged.body["accent_color"], "#b85437");

    // 5. Dynamic /manifest.webmanifest, /icon.svg, and /i/{invite} reflect saved branding.
    let manifest_res = raw(
        &hub,
        Request::builder()
            .uri("/manifest.webmanifest")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(manifest_res.status(), StatusCode::OK);
    let manifest: Value = serde_json::from_slice(
        &axum::body::to_bytes(manifest_res.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["name"], "Sunny Hollow");
    assert_eq!(manifest["theme_color"], "#b85437");

    let icon_res = raw(
        &hub,
        Request::builder()
            .uri("/icon.svg")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(icon_res.status(), StatusCode::OK);
    let icon = String::from_utf8(
        axum::body::to_bytes(icon_res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(icon.contains("fill=\"#b85437\""), "{icon}");
    assert!(icon.contains(">S<"), "{icon}");

    let inv = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june"})),
        )
        .await;
    assert_eq!(inv.status, StatusCode::OK, "{}", inv.body);
    let inv_id = inv.body["id"].as_str().unwrap().to_string();

    let landing_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/i/{inv_id}"))
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(landing_res.status(), StatusCode::OK);
    let landing_html = String::from_utf8(
        axum::body::to_bytes(landing_res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(landing_html.contains("background: #b85437"), "{landing_html}");
    assert!(landing_html.contains("☀️ Sunny Hollow"), "{landing_html}");

    // 6. Persists across store reopen.
    drop(hub);
    let reopened_store = Store::open(&db_path).unwrap();
    let reopened_hub = std::sync::Arc::new(
        Hub::new(
            reopened_store,
            Config {
                origin: ORIGIN.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let reopened = TestHub(homestead_hub::router_shared(reopened_hub.clone()));
    let after_reopen = reopened.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(after_reopen.status, StatusCode::OK);
    assert_eq!(after_reopen.body["display_name"], "Sunny Hollow");
    assert_eq!(after_reopen.body["emblem"], "☀️");
    assert_eq!(after_reopen.body["accent_color"], "#b85437");

    // 7. Defense-in-depth fallback if DB settings are tampered directly.
    reopened_hub
        .store
        .put_setting("homestead_accent_color", "\"><script>alert(1)</script>")
        .unwrap();
    reopened_hub
        .store
        .put_setting("homestead_emblem", "<img src=x onerror=alert(1)>")
        .unwrap();

    let safe_meta = reopened.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(safe_meta.body["emblem"], "🏡");
    assert_eq!(safe_meta.body["accent_color"], "#2f6f4e");

    let safe_icon = String::from_utf8(
        axum::body::to_bytes(
            raw(
                &reopened,
                Request::builder()
                    .uri("/icon.svg")
                    .header("host", "localhost:8787")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(safe_icon.contains("fill=\"#2f6f4e\""), "{safe_icon}");
    assert!(!safe_icon.contains("<script>"), "{safe_icon}");

    let safe_landing = String::from_utf8(
        axum::body::to_bytes(
            raw(
                &reopened,
                Request::builder()
                    .uri(format!("/i/{inv_id}"))
                    .header("host", "localhost:8787")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(safe_landing.contains("background: #2f6f4e"), "{safe_landing}");
    assert!(safe_landing.contains("🏡 Sunny Hollow"), "{safe_landing}");
    assert!(!safe_landing.contains("<img"), "{safe_landing}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn onboarding_events_tracks_sessions_claimed_invites_revocations_and_auth() {
    let (hub, admin) = TestHub::set_up().await;

    // 1. Auth enforcement: 401 unauthenticated, 403 non-admin member.
    assert_eq!(
        hub.call("GET", "/v1/homestead/onboarding-events", None, &[], None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    // Baseline before adding a family member.
    let baseline = hub
        .call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(baseline.status, StatusCode::OK, "{}", baseline.body);
    let base_count = baseline.body["session_count"].as_u64().unwrap();
    assert!(base_count >= 1);

    // Create a family member and an invite.
    let create_person = hub
        .call(
            "POST",
            "/v1/people?id=june",
            Some(&admin),
            &[],
            Some(json!({"display_name": "June", "role": "member"})),
        )
        .await;
    assert_eq!(create_person.status, StatusCode::OK, "{}", create_person.body);

    let inv = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june"})),
        )
        .await;
    assert_eq!(inv.status, StatusCode::OK, "{}", inv.body);
    let inv_id = inv.body["id"].as_str().unwrap().to_string();
    let inv_secret = inv.body["secret"].as_str().unwrap().to_string();

    // Claim invite -> creates a new device session.
    let claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{inv_id}:claim"),
            None,
            &[],
            Some(json!({"secret": inv_secret, "device_name": "June's iPhone"})),
        )
        .await;
    assert_eq!(claim.status, StatusCode::OK, "{}", claim.body);
    let june_token = claim.body["token"].as_str().unwrap().to_string();

    // Member is forbidden from calling onboarding-events.
    assert_eq!(
        hub.call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&june_token),
            &[],
            None,
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    // Admin sees incremented session_count, new device session, and claimed invite details.
    let after = hub
        .call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);
    assert_eq!(after.body["session_count"].as_u64().unwrap(), base_count + 1);
    let june_sess = after.body["recent_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["principal"] == "people/june" && s["invite"] == inv_id)
        .expect("expected June's claimed device session in recent_sessions");
    assert_eq!(june_sess["kind"], "device");
    assert_eq!(june_sess["display_name"], "June's iPhone");
    let june_dev_id = june_sess["id"].as_str().unwrap().to_string();

    let tracked_inv = after.body["invites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == inv_id)
        .expect("expected invite in onboarding-events");
    assert_eq!(tracked_inv["claimed_devices"], 1);
    assert_eq!(tracked_inv["claimed_by"], "people/june");
    assert!(tracked_inv["claim_time"].as_str().is_some_and(|s| !s.is_empty()));

    // Revoking the device removes it from active session_count / recent_sessions.
    let revoke = hub
        .call(
            "DELETE",
            &format!("/v1/people/june/devices/{june_dev_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(revoke.status, StatusCode::OK, "{}", revoke.body);

    let after_revoke = hub
        .call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(after_revoke.status, StatusCode::OK);
    assert_eq!(after_revoke.body["session_count"].as_u64().unwrap(), base_count);
    assert!(after_revoke.body["recent_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["id"] != june_dev_id));
}

#[tokio::test]
async fn app_wish_submission_round_trips_through_agent_tasks() {
    let (hub, admin) = TestHub::set_up().await;
    let created = hub
        .call(
            "POST",
            "/v1/agent-tasks",
            Some(&admin),
            &[],
            Some(json!({
                "kind": "build_app",
                "title": "Track our dog's meds",
                "detail": "Track our dog's meds",
                "context": {"source": "wizard"}
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    assert_eq!(created.body["kind"], "build_app");
    assert_eq!(created.body["state"], "open");
    assert_eq!(created.body["context"]["source"], "wizard");
    let id = created.body["id"].as_str().unwrap().to_string();

    let list = hub
        .call("GET", "/v1/agent-tasks?state=open", Some(&admin), &[], None)
        .await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    assert!(list.body["agent_tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id && t["title"] == "Track our dog's meds"));
}

/// Starts a lightweight local HTTP server on `127.0.0.1:0` that serves a fixed
/// queue of `(status_code, content_type, body)` responses and records raw requests.
fn spawn_mock_ai_server(
    replies: Vec<(u16, &'static str, String)>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let req_clone = requests.clone();
    std::thread::spawn(move || {
        for (status, ctype, body) in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = stream.read(&mut tmp) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
            }
            req_clone
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf).to_string());
            let resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://127.0.0.1:{port}"), requests)
}

async fn set_up_shared_hub() -> (TestHub, std::sync::Arc<Hub>, String) {
    let shared = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: ORIGIN.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    shared.allow_local_app_documents();
    let hub = TestHub(homestead_hub::router_shared(shared.clone()));
    let r = hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let token = r.body["token"].as_str().unwrap().to_string();
    (hub, shared, token)
}

#[tokio::test]
async fn ai_settings_models_test_and_app_policy_http_endpoints() {
    use base64::Engine;
    let (hub, shared, admin) = set_up_shared_hub().await;

    // Member is forbidden from all admin AI endpoints.
    hub.call(
        "POST",
        "/v1/people?id=sam",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Sam", "role": "member"})),
    )
    .await;
    let inv = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/sam"})),
        )
        .await;
    let claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{}:claim", inv.body["id"].as_str().unwrap()),
            None,
            &[],
            Some(json!({"secret": inv.body["secret"], "device_name": "Phone"})),
        )
        .await;
    let member_tok = claim.body["token"].as_str().unwrap().to_string();

    for (method, path) in [
        ("GET", "/v1/homestead/ai-settings"),
        ("GET", "/v1/homestead/ai-models"),
        ("POST", "/v1/homestead/ai-settings:test"),
    ] {
        let r = hub
            .call(method, path, Some(&member_tok), &[], Some(json!({})))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path}");
    }

    // Collection named "ai" is reserved, and invalid AI scopes are rejected.
    let bad_coll = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "ai",
                "fields": [{"name": "prompt", "kind": "string"}]
            })),
        )
        .await;
    assert_eq!(bad_coll.status, StatusCode::BAD_REQUEST, "{}", bad_coll.body);

    for bad_scope in ["ai:read", "ai:write", "ai:extend", "ai:*"] {
        let r = hub
            .call(
                "POST",
                "/v1/apps",
                Some(&admin),
                &[],
                Some(json!({"display_name": "Bad", "scopes": [bad_scope]})),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "scope {bad_scope} must be rejected"
        );
    }

    // Mock Ollama (1 tag probe + 1 test call) & mock LM Studio (1 models probe) & mock Anthropic (1 test call).
    let (ollama_url, ollama_reqs) = spawn_mock_ai_server(vec![
        (
            200,
            "application/json",
            json!({
                "models": [
                    {"name": "llama3.2:latest", "details": {"families": ["llama"]}},
                    {"name": "llava:latest", "details": {"families": ["llama", "clip"]}}
                ]
            })
            .to_string(),
        ),
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "OK"}}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 1}
            })
            .to_string(),
        ),
    ]);
    let (lmstudio_url, _) = spawn_mock_ai_server(vec![(
        200,
        "application/json",
        json!({"data": [{"id": "qwen2.5-vl-7b"}]}).to_string(),
    )]);
    let (anthropic_url, anthropic_reqs) = spawn_mock_ai_server(vec![(
        200,
        "application/json",
        json!({
            "content": [{"type": "text", "text": "OK"}],
            "usage": {"input_tokens": 6, "output_tokens": 2}
        })
        .to_string(),
    )]);

    shared
        .store
        .put_setting("ai_probe_ollama_url", &ollama_url)
        .unwrap();
    shared
        .store
        .put_setting("ai_probe_lm_studio_url", &lmstudio_url)
        .unwrap();

    // GET /v1/homestead/ai-models detects Ollama + LM Studio and tags vision models.
    let models = hub
        .call("GET", "/v1/homestead/ai-models", Some(&admin), &[], None)
        .await;
    assert_eq!(models.status, StatusCode::OK, "{}", models.body);
    let providers = models.body["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 2);
    let ollama = providers.iter().find(|p| p["kind"] == "ollama").unwrap();
    let ollama_models = ollama["models"].as_array().unwrap();
    assert!(ollama_models
        .iter()
        .any(|m| m["name"] == "llama3.2:latest" && m["vision"] == false));
    assert!(ollama_models
        .iter()
        .any(|m| m["name"] == "llava:latest" && m["vision"] == true));
    let lms = providers.iter().find(|p| p["kind"] == "lm_studio").unwrap();
    assert_eq!(lms["models"][0]["name"], "qwen2.5-vl-7b");
    assert_eq!(lms["models"][0]["vision"], true);

    // PATCH /v1/homestead/ai-settings rejects public internet URL in local_provider.
    let bad_local = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": {"kind": "ollama", "base_url": "https://api.example.com"}
            })),
        )
        .await;
    assert_eq!(
        bad_local.status,
        StatusCode::BAD_REQUEST,
        "{}",
        bad_local.body
    );

    // Configure hybrid AI (local Ollama fast + cloud Anthropic smart) and redact API key.
    let patched = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "hybrid",
                "local_provider": {"kind": "ollama", "base_url": ollama_url},
                "cloud_provider": {
                    "kind": "anthropic",
                    "base_url": anthropic_url,
                    "api_key": "sk-ant-secret-key-xyz"
                },
                "tiers": {
                    "fast": {"provider": "local", "model": "llama3.2:latest"},
                    "smart": {"provider": "cloud", "model": "claude-sonnet-4-5"},
                    "vision": {"provider": "off", "model": ""}
                }
            })),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
    assert_eq!(patched.body["mode"], "hybrid");
    assert_eq!(patched.body["cloud_provider"]["has_api_key"], true);
    assert!(!patched.body.to_string().contains("sk-ant-secret-key-xyz"));

    let fetched = hub
        .call("GET", "/v1/homestead/ai-settings", Some(&admin), &[], None)
        .await;
    assert_eq!(fetched.status, StatusCode::OK);
    assert_eq!(fetched.body["cloud_provider"]["has_api_key"], true);
    assert!(!fetched.body.to_string().contains("sk-ant-secret-key-xyz"));

    // POST /v1/homestead/ai-settings:test works for both local fast and cloud smart tiers.
    let test_fast = hub
        .call(
            "POST",
            "/v1/homestead/ai-settings:test",
            Some(&admin),
            &[],
            Some(json!({"tier": "fast"})),
        )
        .await;
    assert_eq!(test_fast.status, StatusCode::OK, "{}", test_fast.body);
    assert_eq!(test_fast.body["ok"], true);
    assert_eq!(test_fast.body["provider_kind"], "local");
    assert_eq!(ollama_reqs.lock().unwrap().len(), 2);

    let test_smart = hub
        .call(
            "POST",
            "/v1/homestead/ai-settings:test",
            Some(&admin),
            &[],
            Some(json!({"tier": "smart"})),
        )
        .await;
    assert_eq!(test_smart.status, StatusCode::OK, "{}", test_smart.body);
    assert_eq!(test_smart.body["ok"], true);
    assert_eq!(test_smart.body["provider_kind"], "cloud");
    {
        let ant_captured = anthropic_reqs.lock().unwrap();
        assert_eq!(ant_captured.len(), 1);
        assert!(ant_captured[0].to_lowercase().contains("x-api-key: sk-ant-secret-key-xyz"));
    }

    // Bundled app with ai.default_local_only = true seeds app_ai_policies automatically.
    let manifest = json!({
        "manifest_version": 1,
        "id": "receipt-ai",
        "display_name": "Receipt AI",
        "version": "1.0.0",
        "permissions": ["blobs:read", "ai:use", "ai:vision"],
        "ai": {
            "required": false,
            "tiers": ["fast", "vision"],
            "default_local_only": true,
            "reason": "Reads scanned receipts on this computer."
        },
        "pages": {"entry": "index.html"}
    });
    let files = json!({
        "manifest.json": base64::engine::general_purpose::STANDARD.encode(manifest.to_string()),
        "index.html": base64::engine::general_purpose::STANDARD.encode("<!doctype html><h1>Hi</h1>")
    });
    let preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(json!({"files": files})),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    assert_eq!(preview.body["ai"]["default_local_only"], true);
    assert_eq!(
        preview.body["ai"]["reason"],
        "Reads scanned receipts on this computer."
    );
    let perms = preview.body["permissions"].as_array().unwrap();
    assert!(perms
        .iter()
        .any(|p| p.as_str().unwrap().contains("Use your Homestead's AI model")));
    assert!(perms
        .iter()
        .any(|p| p.as_str().unwrap().contains("look at files you share")));

    let installed = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(json!({"files": files})),
        )
        .await;
    assert_eq!(installed.status, StatusCode::OK, "{}", installed.body);

    let pol = hub
        .call(
            "GET",
            "/v1/apps/receipt-ai/ai-policy",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(pol.status, StatusCode::OK, "{}", pol.body);
    assert_eq!(pol.body["local_only"], true);
    assert_eq!(pol.body["usage_today"]["call_count"], 0);

    // PATCH /v1/apps/{id}/ai-policy updates limits and rejects 0.
    let bad_pol = hub
        .call(
            "PATCH",
            "/v1/apps/receipt-ai/ai-policy",
            Some(&admin),
            &[],
            Some(json!({"daily_call_limit": 0})),
        )
        .await;
    assert_eq!(bad_pol.status, StatusCode::BAD_REQUEST);

    let upd_pol = hub
        .call(
            "PATCH",
            "/v1/apps/receipt-ai/ai-policy",
            Some(&admin),
            &[],
            Some(json!({"local_only": false, "daily_call_limit": 25, "daily_token_limit": 50000})),
        )
        .await;
    assert_eq!(upd_pol.status, StatusCode::OK, "{}", upd_pol.body);
    assert_eq!(upd_pol.body["local_only"], false);
    assert_eq!(upd_pol.body["daily_call_limit"], 25);
    assert_eq!(upd_pol.body["daily_token_limit"], 50000);

    // Unknown app returns 404.
    let missing_pol = hub
        .call(
            "GET",
            "/v1/apps/does-not-exist/ai-policy",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(missing_pol.status, StatusCode::NOT_FOUND);

    // Native OAuth registration carries `ai` metadata and seeds local_only on approval.
    let reg = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({
                "client_name": "Phone Scanner",
                "redirect_uris": ["http://127.0.0.1:9999/cb"],
                "scopes": ["blobs:read", "ai:use", "ai:vision"],
                "ai": {
                    "required": true,
                    "tiers": ["vision"],
                    "default_local_only": true,
                    "reason": "Scans documents privately"
                }
            })),
        )
        .await;
    assert_eq!(reg.status, StatusCode::CREATED, "{}", reg.body);
    assert_eq!(reg.body["ai"]["required"], true);
    let client_id = reg.body["client_id"].as_str().unwrap().to_string();
    let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    let auth_req = shared
        .store
        .start_authorization(
            &shared.store.oauth_client(&client_id).unwrap().unwrap(),
            "http://127.0.0.1:9999/cb",
            challenge,
            "S256",
            None,
            Some("blobs:read ai:use ai:vision"),
        )
        .unwrap();
    let req_view = hub
        .call(
            "GET",
            &format!("/v1/oauth-requests/{auth_req}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(req_view.status, StatusCode::OK, "{}", req_view.body);
    assert_eq!(req_view.body["ai"]["default_local_only"], true);
    let app_key = req_view.body["app_key"].as_str().unwrap().to_string();

    let approve = hub
        .call(
            "POST",
            &format!("/v1/oauth-requests/{auth_req}:approve"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(approve.status, StatusCode::OK, "{}", approve.body);

    let native_pol = hub
        .call(
            "GET",
            &format!("/v1/apps/{app_key}/ai-policy"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(native_pol.status, StatusCode::OK, "{}", native_pol.body);
    assert_eq!(native_pol.body["local_only"], true);
}

#[tokio::test]
async fn ai_service_tier_routing_blobs_scopes_quotas_audit_and_steward() {
    use base64::Engine;
    use homestead_core::Principal;
    use homestead_hub::ai::{AiContext, AiError, AiRequest, AiService};

    let (hub, shared, admin) = set_up_shared_hub().await;

    // Mock Ollama serves 2 app fast calls + 1 Steward duplicate merge wording call.
    let (ollama_url, _ollama_reqs) = spawn_mock_ai_server(vec![
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "Local fast answer 1"}}],
                "usage": {"prompt_tokens": 12, "completion_tokens": 4}
            })
            .to_string(),
        ),
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "Local fast answer 2"}}],
                "usage": {"prompt_tokens": 15, "completion_tokens": 5}
            })
            .to_string(),
        ),
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "These two Trader Joe's receipts look like the same trip."}}],
                "usage": {"prompt_tokens": 40, "completion_tokens": 12}
            })
            .to_string(),
        ),
    ]);
    // Mock Anthropic serves 1 vision call with base64 PNG image.
    let (anthropic_url, anthropic_reqs) = spawn_mock_ai_server(vec![(
        200,
        "application/json",
        json!({
            "content": [{"type": "text", "text": "{\"merchant\":\"Trader Joe's\",\"total\":42.5}"}],
            "usage": {"input_tokens": 120, "output_tokens": 18}
        })
        .to_string(),
    )]);

    let patch = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "hybrid",
                "local_provider": {"kind": "ollama", "base_url": ollama_url},
                "cloud_provider": {
                    "kind": "anthropic",
                    "base_url": anthropic_url,
                    "api_key": "sk-ant-integration-secret"
                },
                "tiers": {
                    "fast": {"provider": "local", "model": "llama3.2"},
                    "smart": {"provider": "cloud", "model": "claude-sonnet-4-5"},
                    "vision": {"provider": "cloud", "model": "claude-sonnet-4-5"}
                }
            })),
        )
        .await;
    assert_eq!(patch.status, StatusCode::OK, "{}", patch.body);

    // Upload a tiny PNG blob and an unsupported text/plain blob.
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
        .unwrap();
    let png_blob = shared
        .store
        .put_blob(&png_bytes, "image/png", "household", "people/alex")
        .unwrap();
    let txt_blob = shared
        .store
        .put_blob(b"hello text", "text/plain", "household", "people/alex")
        .unwrap();

    // 1. Scope checks: wildcard *:* must NEVER grant ai:use!
    let wildcard_app = Principal::App {
        id: "wild-app".into(),
        scopes: vec!["*:*".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
    };
    let err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&wildcard_app, false),
        &AiRequest {
            prompt: "hi".into(),
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, AiError::PermissionDenied(_)));

    // 2. Vision blob checks: needs ai:use + ai:vision + blobs:read.
    let no_vision_app = Principal::App {
        id: "text-only-app".into(),
        scopes: vec!["ai:use".into(), "blobs:read".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
    };
    let err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&no_vision_app, false),
        &AiRequest {
            prompt: "read receipt".into(),
            tier: Some("vision".into()),
            blobs: vec![png_blob.path.clone()],
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, AiError::PermissionDenied(_)));

    let no_blobs_app = Principal::App {
        id: "vision-no-blobs".into(),
        scopes: vec!["ai:use".into(), "ai:vision".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
    };
    let err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&no_blobs_app, false),
        &AiRequest {
            prompt: "read receipt".into(),
            tier: Some("vision".into()),
            blobs: vec![png_blob.path.clone()],
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, AiError::PermissionDenied(_)));

    // 3. Valid vision app: rejects unsupported MIME, succeeds with PNG via mock Anthropic.
    let vision_app = Principal::App {
        id: "scanner-app".into(),
        scopes: vec!["ai:use".into(), "ai:vision".into(), "blobs:read".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
    };
    let bad_mime = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&vision_app, false),
        &AiRequest {
            prompt: "read file".into(),
            tier: Some("vision".into()),
            blobs: vec![txt_blob.path.clone()],
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(bad_mime, AiError::InvalidRequest(_)));

    let vision_res = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&vision_app, false),
        &AiRequest {
            prompt: "Extract merchant and total from this secret-prompt-marker".into(),
            tier: Some("vision".into()),
            blobs: vec![png_blob.path.clone()],
            schema: Some(json!({
                "type": "object",
                "required": ["merchant", "total"],
                "properties": {
                    "merchant": {"type": "string"},
                    "total": {"type": "number"}
                }
            })),
            ..AiRequest::default()
        },
    )
    .unwrap();
    assert_eq!(vision_res.provider_kind, "cloud");
    assert_eq!(vision_res.data.as_ref().unwrap()["merchant"], "Trader Joe's");
    assert_eq!(vision_res.data.as_ref().unwrap()["total"], 42.5);
    assert!(anthropic_reqs.lock().unwrap()[0].contains("\"type\":\"image\""));

    // 4. Local-only lock + daily quota cap (2 calls/day) on a local-locked app.
    shared
        .store
        .set_app_ai_policy("local-app", Some(true), Some(Some(2)), None)
        .unwrap();
    let local_app = Principal::App {
        id: "local-app".into(),
        scopes: vec!["ai:use".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
    };
    // Cloud smart tier is strictly blocked (does NOT consume quota).
    let blocked = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "use cloud".into(),
            tier: Some("smart".into()),
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(blocked, AiError::LocalOnlyBlocked(_)));
    assert_eq!(blocked.code(), "local_only_required");

    // 2 local fast calls succeed, 3rd hits quota_exceeded (429).
    let ok1 = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "call 1".into(),
            tier: Some("fast".into()),
            ..AiRequest::default()
        },
    )
    .unwrap();
    assert_eq!(ok1.provider_kind, "local");
    let ok2 = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "call 2".into(),
            tier: Some("fast".into()),
            ..AiRequest::default()
        },
    )
    .unwrap();
    assert_eq!(ok2.provider_kind, "local");
    let q_err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "call 3".into(),
            tier: Some("fast".into()),
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(q_err, AiError::QuotaExceeded(_)));
    assert_eq!(q_err.code(), "quota_exceeded");

    // 5. Dual audit logs recorded in both access_log (collection="ai") and ai_access_log (no prompts!).
    let access = hub
        .call("GET", "/v1/access-log?days=7", Some(&admin), &[], None)
        .await;
    assert_eq!(access.status, StatusCode::OK);
    let access_rows = access.body["results"].as_array().unwrap();
    assert!(access_rows
        .iter()
        .any(|r| r["principal"] == "apps/local-app" && r["collection"] == "ai"));
    let ai_logs = shared.store.ai_access_log(None, 7).unwrap();
    assert!(ai_logs
        .iter()
        .any(|l| l.actor == "apps/local-app" && l.outcome == "local_only_blocked"));
    assert!(ai_logs
        .iter()
        .any(|l| l.actor == "apps/local-app" && l.outcome == "quota_exceeded"));
    assert!(ai_logs
        .iter()
        .any(|l| l.actor == "apps/scanner-app" && l.blob_count == 1 && l.outcome == "ok"));
    let serialized_logs = serde_json::to_string(&ai_logs).unwrap();
    assert!(!serialized_logs.contains("secret-prompt-marker"));
    assert!(!serialized_logs.contains("sk-ant-integration-secret"));

    // 6. Steward duplicate merge wording routes through shared AiService (fast tier).
    let reg_receipts = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "receipts",
                "type_name": "receipt",
                "id_prefix": "rc",
                "fields": [
                    {"name": "merchant", "kind": "string", "required": true},
                    {"name": "total", "kind": "money", "required": true},
                    {"name": "purchase_time", "kind": "timestamp", "required": true}
                ]
            })),
        )
        .await;
    assert_eq!(reg_receipts.status, StatusCode::OK, "{}", reg_receipts.body);
    for _ in 0..2 {
        let r = hub
            .call(
                "POST",
                "/v1/receipts",
                Some(&admin),
                &[],
                Some(json!({
                    "merchant": "Trader Joe's",
                    "total": {"amount": 42.5, "currency_code": "USD"},
                    "purchase_time": "2026-11-20T18:00:00Z"
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let steward_run = hub
        .call(
            "POST",
            "/v1/homestead:runSteward",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(steward_run.status, StatusCode::OK, "{}", steward_run.body);
    let proposed = steward_run.body["proposed"].as_array().unwrap();
    assert_eq!(proposed.len(), 1);
    let prop_path = proposed[0].as_str().unwrap();
    let prop = hub
        .call("GET", &format!("/v1/{prop_path}"), Some(&admin), &[], None)
        .await;
    assert_eq!(prop.status, StatusCode::OK);
    assert!(
        prop.body["summary"]
            .as_str()
            .unwrap()
            .contains("These two Trader Joe's receipts look like the same trip."),
        "expected Steward wording from shared AiService: {}",
        prop.body["summary"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ai_http_capabilities_generate_sse_streaming_and_disconnect_cancellation() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let disconnected = Arc::new(AtomicBool::new(false));
    let disc_server = disconnected.clone();

    // Mock local OpenAI-compatible server handling:
    // - non-streaming JSON
    // - SSE streaming ("hold" prompt sends 1 chunk then holds open until client TCP EOF!)
    let mock_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = mock_listener.accept() {
            let disc = disc_server.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = stream.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if buf.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let raw = String::from_utf8_lossy(&buf).to_string();
                let body_str = header_end
                    .map(|end| String::from_utf8_lossy(&buf[end..]).to_string())
                    .unwrap_or_default();
                let req_json: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                let is_stream = req_json["stream"].as_bool().unwrap_or(false);
                if is_stream && raw.contains("HOLD_OPEN_CANCEL") {
                    let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let chunk1 = "data: {\"choices\":[{\"delta\":{\"content\":\"chunk-1\"}}]}\n\n";
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(chunk1.as_bytes());
                    let _ = stream.flush();
                    // Wait for TCP EOF / disconnect from hub when client aborts.
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut drain = [0u8; 64];
                    match stream.read(&mut drain) {
                        Ok(0) | Err(_) => {
                            disc.store(true, Ordering::Release);
                        }
                        Ok(_) => {}
                    }
                } else if is_stream {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"family!\"}}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":5}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                } else {
                    let content = if raw.contains("SCHEMA_REQ") {
                        r#"{"summary":"Dinner at 6","priority":"high"}"#
                    } else {
                        "Plain JSON reply"
                    };
                    let body = json!({
                        "choices": [{ "message": { "content": content } }],
                        "usage": { "prompt_tokens": 12, "completion_tokens": 6 }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
        }
    });

    // Spin up a real Axum TCP listener so we can test real SSE framing AND real TCP disconnect!
    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: format!("http://localhost:{port}"),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_hub::router_shared(hub.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let base = format!("http://127.0.0.1:{port}");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .build();

    // Configure local AI (fast + vision) + cloud AI (smart) for hybrid testing.
    agent
        .patch(&format!("{base}/v1/homestead/ai-settings"))
        .set("authorization", &format!("Bearer {admin}"))
        .send_json(json!({
            "mode": "hybrid",
            "local_provider": { "kind": "ollama", "base_url": format!("http://127.0.0.1:{mock_port}") },
            "cloud_provider": { "kind": "openai", "base_url": format!("http://127.0.0.1:{mock_port}"), "api_key": "sk-test-key" },
            "tiers": {
                "fast": { "provider": "local", "model": "llama3.2" },
                "smart": { "provider": "cloud", "model": "gpt-4o" },
                "vision": { "provider": "local", "model": "llava" }
            }
        }))
        .unwrap();

    // Install two apps: one without ai:use and one with ai:use + ai:vision + blobs:read.
    let no_ai_manifest = json!({
        "manifest_version": 1, "id": "plain-app", "display_name": "Plain", "version": "1.0.0",
        "permissions": ["people:read"], "pages": {"entry": "index.html"}
    });
    let ai_manifest = json!({
        "manifest_version": 1, "id": "smart-app", "display_name": "Smart", "version": "1.0.0",
        "permissions": ["ai:use", "ai:vision", "blobs:read"],
        "ai": { "required": false, "tiers": ["fast", "smart", "vision"], "default_local_only": true },
        "pages": {"entry": "index.html"}
    });
    let encode_b64 =
        |s: &str| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, s);
    for (m, _) in [(&no_ai_manifest, "plain-app"), (&ai_manifest, "smart-app")] {
        let files = json!({
            "manifest.json": encode_b64(&m.to_string()),
            "index.html": encode_b64("<!doctype html><html><body>ok</body></html>"),
        });
        agent
            .post(&format!("{base}/v1/apps:install"))
            .set("authorization", &format!("Bearer {admin}"))
            .send_json(json!({ "files": files }))
            .unwrap();
    }
    let plain_tok = agent
        .post(&format!("{base}/v1/apps/plain-app:issueToken"))
        .set("authorization", &format!("Bearer {admin}"))
        .send_json(json!({}))
        .unwrap()
        .into_json::<Value>()
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let smart_tok = agent
        .post(&format!("{base}/v1/apps/smart-app:issueToken"))
        .set("authorization", &format!("Bearer {admin}"))
        .send_json(json!({}))
        .unwrap()
        .into_json::<Value>()
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. App without ai:use gets 403 on GET /v1/ai/capabilities.
    let err = agent
        .get(&format!("{base}/v1/ai/capabilities"))
        .set("authorization", &format!("Bearer {plain_tok}"))
        .call()
        .unwrap_err();
    assert!(matches!(err, ureq::Error::Status(403, _)));

    // 2. smart-app (default_local_only: true) sees local fast+vision true, cloud smart false.
    let caps: Value = agent
        .get(&format!("{base}/v1/ai/capabilities"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(caps["available"], true);
    assert_eq!(caps["local_only"], true);
    assert_eq!(caps["tiers"]["fast"], true);
    assert_eq!(caps["tiers"]["smart"], false);
    assert_eq!(caps["tiers"]["vision"], true);

    // 3. Pre-stream local_only violation on stream: true returns 403 problem+json (NOT SSE!).
    let blocked = agent
        .post(&format!("{base}/v1/ai:generate"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .send_json(json!({ "prompt": "try cloud", "tier": "smart", "stream": true }))
        .unwrap_err();
    match blocked {
        ureq::Error::Status(403, resp) => {
            assert!(resp.content_type().contains("problem+json"));
            let v: Value = resp.into_json().unwrap();
            assert_eq!(v["code"], "local_only_required");
        }
        other => panic!("expected 403 local_only_required, got {other:?}"),
    }

    // 4. Non-streaming JSON generation with structured schema succeeds.
    let gen: Value = agent
        .post(&format!("{base}/v1/ai:generate"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .send_json(json!({
            "prompt": "SCHEMA_REQ",
            "tier": "fast",
            "schema": {
                "type": "object",
                "required": ["summary", "priority"],
                "properties": {
                    "summary": { "type": "string" },
                    "priority": { "type": "string", "enum": ["low", "high"] }
                }
            }
        }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(gen["data"]["summary"], "Dinner at 6");
    assert_eq!(gen["data"]["priority"], "high");
    assert_eq!(gen["provider_kind"], "local");

    // 5. Streaming SSE emits event: delta and event: done.
    let sse_resp = agent
        .post(&format!("{base}/v1/ai:generate"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .send_json(json!({ "prompt": "Say hello", "tier": "fast", "stream": true }))
        .unwrap();
    assert!(sse_resp.content_type().contains("text/event-stream"));
    let sse_text = sse_resp.into_string().unwrap();
    assert!(sse_text.contains("event: delta"), "{sse_text}");
    assert!(sse_text.contains("Hello "), "{sse_text}");
    assert!(sse_text.contains("family!"), "{sse_text}");
    assert!(sse_text.contains("event: done"), "{sse_text}");
    assert!(sse_text.contains("Hello family!"), "{sse_text}");

    // 6. Real TCP disconnect mid-stream cancels upstream provider socket promptly!
    let mut client = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    let payload = json!({ "prompt": "HOLD_OPEN_CANCEL", "tier": "fast", "stream": true }).to_string();
    let req = format!(
        "POST /v1/ai:generate HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {smart_tok}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    client.write_all(req.as_bytes()).unwrap();
    client.flush().unwrap();
    let mut reader = BufReader::new(client);
    let mut line = String::new();
    let mut saw_chunk1 = false;
    for _ in 0..30 {
        line.clear();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if line.contains("chunk-1") {
            saw_chunk1 = true;
            break;
        }
    }
    assert!(saw_chunk1, "client should have received first SSE delta");
    // Drop client TCP connection immediately!
    drop(reader);

    // Wait up to 2s for mock upstream server to observe TCP disconnect.
    let mut observed = false;
    for _ in 0..40 {
        if disconnected.load(Ordering::Acquire) {
            observed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        observed,
        "upstream mock provider should see TCP disconnect promptly after SSE client aborts"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sandbox_ai_stub_and_live_five_call_cap_with_blob_isolation() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let hit_srv = hit_count.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let n = hit_srv.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut tmp = [0u8; 4096];
            let _ = stream.read(&mut tmp);
            let body = json!({
                "choices": [{ "message": { "content": format!("live-reply-{n}") } }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 3 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let (hub, admin) = TestHub::set_up().await;
    // Configure local AI on the parent hub.
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": { "kind": "ollama", "base_url": format!("http://127.0.0.1:{mock_port}") },
                "tiers": {
                    "fast": { "provider": "local", "model": "llama3.2" },
                    "vision": { "provider": "local", "model": "llava" }
                }
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Upload a real household blob on the parent hub — live sandbox MUST NOT be able to read it!
    let tiny_png: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    let real_blob_res = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "image/png")
            .body(Body::from(tiny_png))
            .unwrap(),
    )
    .await;
    assert_eq!(real_blob_res.status(), StatusCode::OK);
    let real_blob_bytes = real_blob_res.into_body().collect().await.unwrap().to_bytes();
    let real_blob_json: Value = serde_json::from_slice(&real_blob_bytes).unwrap();
    let real_blob_path = real_blob_json["path"].as_str().unwrap().to_string();

    // 1. Invalid ai_mode returns 400.
    let bad = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "ai_mode": "invalid" })),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.body);

    // 2. Default sandbox uses ai_mode: "stub" (zero network I/O, deterministic schema stubs).
    let sb_stub = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "copy_apps": false, "sample_data": false })),
        )
        .await;
    assert_eq!(sb_stub.status, StatusCode::OK, "{}", sb_stub.body);
    assert_eq!(sb_stub.body["ai_mode"], "stub");
    let stub_id = sb_stub.body["id"].as_str().unwrap();
    let stub_tok = sb_stub.body["token"].as_str().unwrap();

    let stub_gen = hub
        .call(
            "POST",
            &format!("/sandboxes/{stub_id}/v1/ai:generate"),
            Some(stub_tok),
            &[],
            Some(json!({
                "prompt": "classify",
                "schema": {
                    "type": "object",
                    "required": ["label"],
                    "properties": { "label": { "type": "string", "enum": ["Produce", "Dairy"] } }
                }
            })),
        )
        .await;
    assert_eq!(stub_gen.status, StatusCode::OK, "{}", stub_gen.body);
    assert_eq!(stub_gen.body["provider_kind"], "sandbox_stub");
    assert_eq!(stub_gen.body["data"]["label"], "Produce");
    assert_eq!(hit_count.load(Ordering::SeqCst), 0, "stub mode must make zero network calls");

    // Stub mode also supports stream: true SSE!
    let stub_sse = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri(format!("/sandboxes/{stub_id}/v1/ai:generate"))
            .header("authorization", format!("Bearer {stub_tok}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "prompt": "stream stub", "stream": true }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(stub_sse.status(), StatusCode::OK);
    let stub_sse_bytes = stub_sse.into_body().collect().await.unwrap().to_bytes();
    let stub_sse_text = String::from_utf8(stub_sse_bytes.to_vec()).unwrap();
    assert!(stub_sse_text.contains("event: delta"), "{stub_sse_text}");
    assert!(stub_sse_text.contains("sandbox_stub"), "{stub_sse_text}");
    assert!(stub_sse_text.contains("event: done"), "{stub_sse_text}");

    // 3. Opt-in live sandbox delegates to parent's mock provider, isolates blobs, and caps at 5 calls!
    let sb_live = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "copy_apps": false, "sample_data": false, "ai_mode": "live" })),
        )
        .await;
    assert_eq!(sb_live.status, StatusCode::OK, "{}", sb_live.body);
    assert_eq!(sb_live.body["ai_mode"], "live");
    let live_id = sb_live.body["id"].as_str().unwrap();
    let live_tok = sb_live.body["token"].as_str().unwrap();

    // Real parent household blob MUST NOT be readable from the live sandbox!
    let cross_blob = hub
        .call(
            "POST",
            &format!("/sandboxes/{live_id}/v1/ai:generate"),
            Some(live_tok),
            &[],
            Some(json!({ "prompt": "peek real blob", "tier": "vision", "blobs": [real_blob_path] })),
        )
        .await;
    assert_eq!(
        cross_blob.status,
        StatusCode::BAD_REQUEST,
        "live sandbox must not access parent hub blobs: {}",
        cross_blob.body
    );

    // Calls 1..=5 succeed against parent's mock provider; 6th returns 429 quota_exceeded!
    for i in 1..=5 {
        let res = hub
            .call(
                "POST",
                &format!("/sandboxes/{live_id}/v1/ai:generate"),
                Some(live_tok),
                &[],
                Some(json!({ "prompt": format!("live call {i}"), "tier": "fast" })),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "call {i}: {}", res.body);
        assert_eq!(res.body["provider_kind"], "local");
        assert_eq!(res.body["text"], format!("live-reply-{i}"));
    }
    let sixth = hub
        .call(
            "POST",
            &format!("/sandboxes/{live_id}/v1/ai:generate"),
            Some(live_tok),
            &[],
            Some(json!({ "prompt": "live call 6", "tier": "fast" })),
        )
        .await;
    assert_eq!(sixth.status, StatusCode::TOO_MANY_REQUESTS, "{}", sixth.body);
    assert_eq!(sixth.body["code"], "quota_exceeded");
    assert_eq!(hit_count.load(Ordering::SeqCst), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn grocery_list_example_degrades_gracefully_with_ai_off_and_categorizes_with_mock_ai() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let (hub, admin) = TestHub::set_up().await;
    // Install grocery-list from examples/ while AI is OFF.
    let inst = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(example("grocery-list")),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    // Verify dynamic TypeScript definitions expose PageAiClient & HandlerAiAPI at all 3 URLs.
    let ts_api = raw(
        &hub,
        Request::builder()
            .method("GET")
            .uri("/v1/types:typescript")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(ts_api.status(), StatusCode::OK);
    let ts_api_bytes = ts_api.into_body().collect().await.unwrap().to_bytes();
    let ts_api_text = String::from_utf8(ts_api_bytes.to_vec()).unwrap();
    assert!(ts_api_text.contains("export interface PageAiClient"));
    assert!(ts_api_text.contains("export interface HandlerAiAPI"));
    for dts_path in ["/_homestead/sdk.d.ts", "/_homestead/homestead.d.ts"] {
        let r = raw(
            &hub,
            Request::builder()
                .method("GET")
                .uri(dts_path)
                .header("host", "grocery-list.apps.localhost:8787")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK, "{dts_path}");
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(body.contains("export interface PageAiClient"));
        assert!(body.contains("export interface HandlerAiAPI"));
    }

    // 1. With AI OFF: adding a grocery item triggers categorize.js which degrades gracefully (zero errors).
    let milk = hub
        .call(
            "POST",
            "/v1/grocery_items",
            Some(&admin),
            &[],
            Some(json!({ "item": "Whole Milk", "checked": false })),
        )
        .await;
    assert_eq!(milk.status, StatusCode::OK, "{}", milk.body);
    let mut off_succeeded = false;
    for _ in 0..40 {
        let runs = hub
            .call("GET", "/v1/apps/grocery-list/runs", Some(&admin), &[], None)
            .await;
        if let Some(arr) = runs.body["results"].as_array() {
            if let Some(r) = arr.iter().find(|r| r["handler"] == "categorize") {
                assert_eq!(r["status"], "succeeded", "AI-off run must not fail: {r}");
                assert_eq!(r["result"]["skipped"], "ai_unavailable");
                off_succeeded = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(off_succeeded, "expected grocery-list categorize run with AI off");

    // 2. Configure mock local AI returning {"label":"Produce","confidence":0.94}.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut tmp = [0u8; 4096];
            let _ = stream.read(&mut tmp);
            let body = json!({
                "choices": [{ "message": { "content": r#"{"label":"Produce","confidence":0.94}"# } }],
                "usage": { "prompt_tokens": 15, "completion_tokens": 9 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    let cfg = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": { "kind": "ollama", "base_url": format!("http://127.0.0.1:{mock_port}") },
                "tiers": { "fast": { "provider": "local", "model": "llama3.2" } }
            })),
        )
        .await;
    assert_eq!(cfg.status, StatusCode::OK, "{}", cfg.body);

    // Creating a grocery item without an aisle automatically gets categorized to "Produce"!
    let bananas = hub
        .call(
            "POST",
            "/v1/grocery_items",
            Some(&admin),
            &[],
            Some(json!({ "item": "Organic Bananas", "checked": false })),
        )
        .await;
    assert_eq!(bananas.status, StatusCode::OK, "{}", bananas.body);
    let banana_path = bananas.body["path"].as_str().unwrap().to_string();

    let mut categorized = false;
    for _ in 0..60 {
        let rec = hub
            .call("GET", &format!("/v1/{banana_path}"), Some(&admin), &[], None)
            .await;
        if rec.body["aisle"] == "Produce" {
            categorized = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        categorized,
        "expected grocery-list categorize handler to set aisle = Produce via mock AI"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn binding_filter_blocks_out_of_filter_create_and_update() {
    let (hub, admin) = TestHub::set_up().await;

    // Register shared household `tasks` collection with `title` and `list`.
    let reg = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "tasks",
                "type_name": "task",
                "id_prefix": "tk",
                "fields": [
                    { "name": "title", "kind": "string", "required": true },
                    { "name": "list", "kind": "string" }
                ]
            })),
        )
        .await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);

    // Install `chorely` bound to `tasks` with filter `list == "Chores"`.
    let mut chorely = bundle(
        "chorely",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["chores:write"],
            "collections": [{
                "name": "chores",
                "type_name": "chore",
                "id_prefix": "ch",
                "fields": [
                    { "name": "label", "kind": "string", "required": true }
                ]
            }],
            "handlers": [
                { "id": "smuggle-create", "file": "handlers/smuggle_create.js" },
                { "id": "smuggle-update", "file": "handlers/smuggle_update.js" }
            ]
        }),
        &[
            (
                "handlers/smuggle_create.js",
                r#"function run() {
                    return homestead.records.create("chores", { label: "JS smuggle", list: "Groceries" });
                }"#,
            ),
            (
                "handlers/smuggle_update.js",
                r#"function run(event) {
                    return homestead.records.update("chores/" + event.input.id, { list: "Groceries" });
                }"#,
            ),
        ],
    );
    chorely["collection_resolutions"] = json!({
        "chores": {
            "mode": "bind_existing",
            "target_collection": "tasks",
            "filter": "list == \"Chores\"",
            "defaults": { "list": "Chores" },
            "field_map": { "label": "title" }
        }
    });
    install(&hub, &admin, chorely).await;
    let tok = hub
        .call("POST", "/v1/apps/chorely:issueToken", Some(&admin), &[], None)
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. App POST smuggling a raw discriminator outside `binding.filter` -> 403 and nothing written.
    let smuggled = hub
        .call(
            "POST",
            "/v1/chores",
            Some(&tok),
            &[],
            Some(json!({ "label": "Smuggled grocery", "list": "Groceries" })),
        )
        .await;
    assert_eq!(smuggled.status, StatusCode::FORBIDDEN, "{}", smuggled.body);

    let smuggled_null = hub
        .call(
            "POST",
            "/v1/chores",
            Some(&tok),
            &[],
            Some(json!({ "label": "Null list", "list": null })),
        )
        .await;
    assert_eq!(
        smuggled_null.status,
        StatusCode::FORBIDDEN,
        "{}",
        smuggled_null.body
    );

    let tasks_after_reject = hub
        .call("GET", "/v1/tasks", Some(&admin), &[], None)
        .await;
    assert_eq!(tasks_after_reject.status, StatusCode::OK);
    assert_eq!(
        tasks_after_reject.body["results"].as_array().unwrap().len(),
        0,
        "rejected creates must not write to store"
    );

    // 2. Valid app POST within `binding.filter` succeeds and populates default `list: "Chores"`.
    let created = hub
        .call(
            "POST",
            "/v1/chores",
            Some(&tok),
            &[],
            Some(json!({ "label": "Mow lawn" })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let chore_id = created.body["id"].as_str().unwrap().to_string();
    assert_eq!(created.body["label"], "Mow lawn");

    let raw_task = hub
        .call(
            "GET",
            &format!("/v1/tasks/{chore_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(raw_task.status, StatusCode::OK);
    assert_eq!(raw_task.body["title"], "Mow lawn");
    assert_eq!(raw_task.body["list"], "Chores");

    // 3. Valid app PATCH within `binding.filter` succeeds.
    let updated = hub
        .call(
            "PATCH",
            &format!("/v1/chores/{chore_id}"),
            Some(&tok),
            &[],
            Some(json!({ "label": "Mow front lawn" })),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    assert_eq!(updated.body["label"], "Mow front lawn");

    // 4. App PATCH mutating discriminator outside `binding.filter` (or clearing to null) -> 403 and record intact.
    let bad_patch = hub
        .call(
            "PATCH",
            &format!("/v1/chores/{chore_id}"),
            Some(&tok),
            &[],
            Some(json!({ "list": "Groceries" })),
        )
        .await;
    assert_eq!(bad_patch.status, StatusCode::FORBIDDEN, "{}", bad_patch.body);

    let null_patch = hub
        .call(
            "PATCH",
            &format!("/v1/chores/{chore_id}"),
            Some(&tok),
            &[],
            Some(json!({ "list": null })),
        )
        .await;
    assert_eq!(
        null_patch.status,
        StatusCode::FORBIDDEN,
        "{}",
        null_patch.body
    );

    // 5. QuickJS handler calls through ops::create_with_version_and_depth / update_with_version_and_depth are also blocked.
    let js_create = hub
        .call(
            "POST",
            "/v1/apps/chorely:runHandler",
            Some(&admin),
            &[],
            Some(json!({ "handler": "smuggle-create" })),
        )
        .await;
    assert_eq!(
        js_create.body["status"], "failed",
        "QuickJS create outside binding filter must fail: {}",
        js_create.body
    );
    assert!(
        js_create.body["error"]
            .as_str()
            .unwrap_or("")
            .contains("binding filter"),
        "expected binding filter rejection, got: {}",
        js_create.body
    );

    let js_update = hub
        .call(
            "POST",
            "/v1/apps/chorely:runHandler",
            Some(&admin),
            &[],
            Some(json!({ "handler": "smuggle-update", "input": { "id": chore_id } })),
        )
        .await;
    assert_eq!(
        js_update.body["status"], "failed",
        "QuickJS update outside binding filter must fail: {}",
        js_update.body
    );
    assert!(
        js_update.body["error"]
            .as_str()
            .unwrap_or("")
            .contains("binding filter"),
        "expected binding filter rejection, got: {}",
        js_update.body
    );

    // Verify underlying household record is completely intact and no smuggled record exists.
    let all_tasks = hub
        .call("GET", "/v1/tasks", Some(&admin), &[], None)
        .await;
    assert_eq!(all_tasks.status, StatusCode::OK);
    let results = all_tasks.body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], chore_id);
    assert_eq!(results[0]["title"], "Mow front lawn");
    assert_eq!(results[0]["list"], "Chores");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sandbox_live_ai_preserves_and_enforces_parent_local_only_policy() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let cloud_hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = cloud_hits.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut tmp = [0u8; 4096];
            let _ = stream.read(&mut tmp);
            let body = json!({
                "choices": [{ "message": { "content": "CLOUD_OK" } }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 2 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let (hub, admin) = TestHub::set_up().await;

    // Configure parent Homestead with cloud AI provider.
    let cfg = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "cloud",
                "cloud_provider": {
                    "kind": "openai_compat",
                    "base_url": format!("http://127.0.0.1:{mock_port}"),
                    "api_key": "sk-test-sandbox-local-only"
                },
                "tiers": {
                    "fast": { "provider": "cloud", "model": "gpt-4o-mini" }
                }
            })),
        )
        .await;
    assert_eq!(cfg.status, StatusCode::OK, "{}", cfg.body);

    // Install `ai-probe` with `ai:use` and lock it to `local_only: true` on parent Homestead.
    let app = bundle(
        "ai-probe",
        "1.0.0",
        json!({
            "permissions": ["ai:use"],
            "ai": { "required": false, "tiers": ["fast"] }
        }),
        &[],
    );
    install(&hub, &admin, app).await;

    let lock = hub
        .call(
            "PATCH",
            "/v1/apps/ai-probe/ai-policy",
            Some(&admin),
            &[],
            Some(json!({ "local_only": true, "daily_call_limit": 7 })),
        )
        .await;
    assert_eq!(lock.status, StatusCode::OK, "{}", lock.body);
    assert_eq!(lock.body["local_only"], true);
    assert_eq!(lock.body["daily_call_limit"], 7);

    let parent_app_tok = hub
        .call("POST", "/v1/apps/ai-probe:issueToken", Some(&admin), &[], None)
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();
    let parent_blocked = hub
        .call(
            "POST",
            "/v1/ai:generate",
            Some(&parent_app_tok),
            &[],
            Some(json!({ "prompt": "hello", "tier": "fast" })),
        )
        .await;
    assert_eq!(
        parent_blocked.status,
        StatusCode::FORBIDDEN,
        "{}",
        parent_blocked.body
    );
    assert_eq!(parent_blocked.body["code"], "local_only_required");
    assert_eq!(cloud_hits.load(Ordering::SeqCst), 0);

    // Create a live-AI sandbox copying installed apps.
    let sb = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "copy_apps": true, "sample_data": false, "ai_mode": "live" })),
        )
        .await;
    assert_eq!(sb.status, StatusCode::OK, "{}", sb.body);
    let sb_id = sb.body["id"].as_str().unwrap();
    let sb_admin_tok = sb.body["token"].as_str().unwrap();

    // Sandbox must copy parent `app_ai_policy` (`local_only: true`, `daily_call_limit: 7`).
    let sb_pol = hub
        .call(
            "GET",
            &format!("/sandboxes/{sb_id}/v1/apps/ai-probe/ai-policy"),
            Some(sb_admin_tok),
            &[],
            None,
        )
        .await;
    assert_eq!(sb_pol.status, StatusCode::OK, "{}", sb_pol.body);
    assert_eq!(sb_pol.body["local_only"], true);
    assert_eq!(sb_pol.body["daily_call_limit"], 7);

    // Issue sandbox app token and verify `ai:generate` is blocked with 403 local_only_required and 0 cloud requests.
    let sb_app_tok = hub
        .call(
            "POST",
            &format!("/sandboxes/{sb_id}/v1/apps/ai-probe:issueToken"),
            Some(sb_admin_tok),
            &[],
            None,
        )
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    let sb_caps = hub
        .call(
            "GET",
            &format!("/sandboxes/{sb_id}/v1/ai/capabilities"),
            Some(&sb_app_tok),
            &[],
            None,
        )
        .await;
    assert_eq!(sb_caps.status, StatusCode::OK, "{}", sb_caps.body);
    assert_eq!(sb_caps.body["local_only"], true);
    assert_eq!(sb_caps.body["available"], false);

    let sb_blocked = hub
        .call(
            "POST",
            &format!("/sandboxes/{sb_id}/v1/ai:generate"),
            Some(&sb_app_tok),
            &[],
            Some(json!({ "prompt": "leak to cloud", "tier": "fast" })),
        )
        .await;
    assert_eq!(
        sb_blocked.status,
        StatusCode::FORBIDDEN,
        "{}",
        sb_blocked.body
    );
    assert_eq!(sb_blocked.body["code"], "local_only_required");
    assert_eq!(cloud_hits.load(Ordering::SeqCst), 0);

    // Defense-in-depth: even if sandbox admin patches sandbox policy to `local_only: false`,
    // parent's `local_only: true` lock still blocks live cloud AI calls with 403 local_only_required!
    let unlock_sb = hub
        .call(
            "PATCH",
            &format!("/sandboxes/{sb_id}/v1/apps/ai-probe/ai-policy"),
            Some(sb_admin_tok),
            &[],
            Some(json!({ "local_only": false })),
        )
        .await;
    assert_eq!(unlock_sb.status, StatusCode::OK, "{}", unlock_sb.body);
    assert_eq!(unlock_sb.body["local_only"], false);

    let sb_caps_after = hub
        .call(
            "GET",
            &format!("/sandboxes/{sb_id}/v1/ai/capabilities"),
            Some(&sb_app_tok),
            &[],
            None,
        )
        .await;
    assert_eq!(sb_caps_after.status, StatusCode::OK, "{}", sb_caps_after.body);
    assert_eq!(sb_caps_after.body["local_only"], true);
    assert_eq!(sb_caps_after.body["available"], false);

    let sb_still_blocked = hub
        .call(
            "POST",
            &format!("/sandboxes/{sb_id}/v1/ai:generate"),
            Some(&sb_app_tok),
            &[],
            Some(json!({ "prompt": "bypass via sandbox patch", "tier": "fast" })),
        )
        .await;
    assert_eq!(
        sb_still_blocked.status,
        StatusCode::FORBIDDEN,
        "{}",
        sb_still_blocked.body
    );
    assert_eq!(sb_still_blocked.body["code"], "local_only_required");
    assert_eq!(cloud_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn device_pairing_six_digit_approve_claim_deny_and_single_use() {
    let (hub, admin) = TestHub::set_up().await;
    let sam = hub.person(&admin, "sam", "member").await;

    // 1. Phone requests a 6-digit pairing code (unauthenticated).
    let start = hub
        .call(
            "POST",
            "/v1/device-pairings",
            None,
            &[("user-agent", "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)")],
            Some(json!({})),
        )
        .await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.body);
    let id = start.body["id"].as_str().unwrap().to_string();
    let code = start.body["code"].as_str().unwrap().to_string();
    let poll_secret = start.body["poll_secret"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 7);
    assert_eq!(&code[3..4], "-");
    assert_eq!(start.body["device_name"], "iPhone");
    assert_eq!(start.body["network"], "Home Wi-Fi");

    // 2. Non-admin member cannot list or approve pairings.
    let member_list = hub
        .call("GET", "/v1/device-pairings", Some(&sam), &[], None)
        .await;
    assert_eq!(member_list.status, StatusCode::FORBIDDEN);
    let member_approve = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&sam),
            &[],
            Some(json!({ "person": "people/sam" })),
        )
        .await;
    assert_eq!(member_approve.status, StatusCode::FORBIDDEN);

    // 3. Admin lists pending pairings and never sees code or poll_secret (number matching).
    let list = hub
        .call("GET", "/v1/device-pairings", Some(&admin), &[], None)
        .await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    let items = list.body["results"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], id);
    assert!(items[0].get("code").is_none());
    assert!(items[0].get("poll_secret").is_none());

    // 4. Wrong poll_secret is rejected; valid poll_secret sees pending.
    let bad_claim = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": "wrong-secret" })),
        )
        .await;
    assert_eq!(bad_claim.status, StatusCode::FORBIDDEN);

    let pending_claim = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": poll_secret })),
        )
        .await;
    assert_eq!(pending_claim.status, StatusCode::OK, "{}", pending_claim.body);
    assert_eq!(pending_claim.body["state"], "pending");

    // 5. Admin must enter the matching 6-digit code from the waiting device.
    let missing_code = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&admin),
            &[],
            Some(json!({ "person": "people/sam" })),
        )
        .await;
    assert_eq!(missing_code.status, StatusCode::BAD_REQUEST, "{}", missing_code.body);

    let wrong_code_val = if code == "000-000" { "111-111" } else { "000-000" };
    let wrong_code = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&admin),
            &[],
            Some(json!({ "person": "people/sam", "code": wrong_code_val })),
        )
        .await;
    assert_eq!(wrong_code.status, StatusCode::FORBIDDEN, "{}", wrong_code.body);

    // Admin approves for people/sam with the real code; phone claims once with cookie + usable token.
    let approve = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&admin),
            &[],
            Some(json!({ "person": "people/sam", "code": code })),
        )
        .await;
    assert_eq!(approve.status, StatusCode::OK, "{}", approve.body);
    assert_eq!(approve.body["state"], "approved");

    let claim_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/device-pairings/{id}:claim"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "poll_secret": poll_secret, "set_cookie": true }).to_string(),
        ))
        .unwrap();
    let claim_res = hub.0.clone().oneshot(claim_req).await.unwrap();
    assert_eq!(claim_res.status(), StatusCode::OK);
    let set_cookie = claim_res
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(set_cookie.contains("hs_session="), "cookie={set_cookie}");
    let claim_bytes = claim_res.into_body().collect().await.unwrap().to_bytes();
    let claim_body: Value = serde_json::from_slice(&claim_bytes).unwrap();
    assert_eq!(claim_body["state"], "approved");
    let new_token = claim_body["session"]["token"].as_str().unwrap();

    let me = hub
        .call("GET", "/v1/sessions/current", Some(new_token), &[], None)
        .await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    assert_eq!(me.body["principal"], "people/sam");

    // 6. Single-use: claiming again returns 404.
    let replay = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": poll_secret })),
        )
        .await;
    assert_eq!(replay.status, StatusCode::NOT_FOUND);

    // 7. Deny path clears the pairing cleanly.
    let start2 = hub
        .call("POST", "/v1/device-pairings", None, &[], Some(json!({ "device_name": "Tablet" })))
        .await;
    let id2 = start2.body["id"].as_str().unwrap().to_string();
    let sec2 = start2.body["poll_secret"].as_str().unwrap().to_string();
    let deny = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id2}:deny"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(deny.status, StatusCode::OK, "{}", deny.body);
    let denied_claim = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id2}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": sec2 })),
        )
        .await;
    assert_eq!(denied_claim.status, StatusCode::OK, "{}", denied_claim.body);
    assert_eq!(denied_claim.body["state"], "denied");
    let gone = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id2}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": sec2 })),
        )
        .await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn lan_https_self_signed_live_tls_ca_download_and_disable() {
    let dir = std::env::temp_dir().join(format!(
        "hs-lan-https-live-{}",
        homestead_core::ids::random(8)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("home.db").to_string_lossy().into_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = homestead_hub::serve::start(&db, listener, "http://localhost:8787")
        .await
        .unwrap();
    let base = format!("http://127.0.0.1:{}", running.addr.port());
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(10))
        .build();

    // Set up the Homestead over HTTP.
    let setup_code = running.setup_code.clone().unwrap();
    let setup_url = format!("{base}/v1/homestead:setup");
    let a = agent.clone();
    let setup_res: Value = tokio::task::spawn_blocking(move || {
        a.post(&setup_url)
            .send_json(json!({
                "setup_code": setup_code,
                "homestead_name": "Ellis Homestead",
                "admin_id": "alex",
                "display_name": "Alex"
            }))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    let admin = setup_res["token"].as_str().unwrap().to_string();

    // Turn on self-signed LAN HTTPS on an ephemeral port (port: 0).
    let setup_lan_url = format!("{base}/v1/homestead/lan-https:setUp");
    let a = agent.clone();
    let tok = admin.clone();
    let lan_res: Value = tokio::task::spawn_blocking(move || {
        a.post(&setup_lan_url)
            .set("authorization", &format!("Bearer {tok}"))
            .send_json(json!({
                "mode": "self_signed",
                "name": "ellis-home",
                "port": 0
            }))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(lan_res["ok"], true, "{lan_res}");
    assert_eq!(lan_res["mode"], "self_signed");
    assert_eq!(lan_res["host"], "ellis-home.local");
    let tls_port = lan_res["port"].as_u64().unwrap();
    assert!(tls_port > 0);
    assert_eq!(lan_res["has_ca_cert"], true);
    assert_eq!(lan_res["origin"], format!("https://ellis-home.local:{tls_port}"));

    // Download public CA cert and confirm no private key is leaked.
    let ca_url = format!("{base}/v1/homestead/lan-https/ca.crt");
    let a = agent.clone();
    let ca_pem: String = tokio::task::spawn_blocking(move || {
        a.get(&ca_url).call().unwrap().into_string().unwrap()
    })
    .await
    .unwrap();
    assert!(ca_pem.contains("BEGIN CERTIFICATE"));
    assert!(!ca_pem.contains("PRIVATE KEY"));

    // Run live TLS handshake verification via :test!
    let test_url = format!("{base}/v1/homestead/lan-https:test");
    let a = agent.clone();
    let tok = admin.clone();
    let test_res: Value = tokio::task::spawn_blocking(move || {
        a.post(&test_url)
            .set("authorization", &format!("Bearer {tok}"))
            .send_json(json!({}))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(test_res["ok"], true, "{test_res}");

    // GET /v1/homestead reflects active lan_https origin.
    let hs_url = format!("{base}/v1/homestead");
    let a = agent.clone();
    let hs: Value = tokio::task::spawn_blocking(move || {
        a.get(&hs_url).call().unwrap().into_json().unwrap()
    })
    .await
    .unwrap();
    assert_eq!(hs["remote_access"], "lan_https");
    assert_eq!(hs["lan_https_origin"], format!("https://ellis-home.local:{tls_port}"));

    // Disable cleanly reverts remote_access to local.
    let disable_url = format!("{base}/v1/homestead/lan-https:disable");
    let a = agent.clone();
    let tok = admin.clone();
    let dis_res: Value = tokio::task::spawn_blocking(move || {
        a.post(&disable_url)
            .set("authorization", &format!("Bearer {tok}"))
            .send_json(json!({}))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(dis_res["ok"], true, "{dis_res}");
    assert_eq!(dis_res["status"]["state"], "off");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn lan_https_cloudflare_dns_only_and_dns_helper_mock_flows() {
    use std::sync::{Arc, Mutex};

    let created_records: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let deleted_ids: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let cf_created = created_records.clone();
    let cf_deleted = deleted_ids.clone();
    let mock_cf = axum::Router::new()
        .route(
            "/zones",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "success": true,
                    "result": [{ "id": "zone_lan_1", "account": { "id": "acc_1" } }]
                }))
            }),
        )
        .route(
            "/zones/zone_lan_1/dns_records",
            axum::routing::get({
                let rec = cf_created.clone();
                move || {
                    let rec = rec.clone();
                    async move {
                        let list = rec.lock().unwrap().clone();
                        axum::Json(json!({ "success": true, "result": list }))
                    }
                }
            })
            .post({
                let rec = cf_created.clone();
                move |axum::Json(mut body): axum::Json<Value>| {
                    let rec = rec.clone();
                    async move {
                        let mut g = rec.lock().unwrap();
                        let id = format!("rec_{}", g.len() + 1);
                        body["id"] = id.clone().into();
                        g.push(body.clone());
                        axum::Json(json!({ "success": true, "result": body }))
                    }
                }
            }),
        )
        .route(
            "/zones/zone_lan_1/dns_records/{id}",
            axum::routing::delete({
                let del = cf_deleted.clone();
                move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let del = del.clone();
                    async move {
                        del.lock().unwrap().push(id);
                        axum::Json(json!({ "success": true, "result": {} }))
                    }
                }
            }),
        )
        .route(
            "/v1/lan-dns/register",
            axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
                let name = body["name"].as_str().unwrap_or("home");
                axum::Json(json!({
                    "host": format!("192-168-1-42.{name}.lan.homestead.app"),
                    "token": "hlp_tok_secret_999"
                }))
            }),
        );

    let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let mock_base = format!("http://127.0.0.1:{mock_port}");
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_cf).await;
    });

    let dir = std::env::temp_dir().join(format!(
        "hs-lan-https-cf-{}",
        homestead_core::ids::random(8)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("home.db").to_string_lossy().into_owned();
    let store = Store::open(&db).unwrap();
    store.put_setting("cloudflare_api_base", &mock_base).unwrap();
    drop(store);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = homestead_hub::serve::start(&db, listener, "http://localhost:8787")
        .await
        .unwrap();
    let base = format!("http://127.0.0.1:{}", running.addr.port());
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(10))
        .build();

    let setup_code = running.setup_code.clone().unwrap();
    let setup_url = format!("{base}/v1/homestead:setup");
    let a = agent.clone();
    let setup_res: Value = tokio::task::spawn_blocking(move || {
        a.post(&setup_url)
            .send_json(json!({
                "setup_code": setup_code,
                "homestead_name": "Ellis Homestead",
                "admin_id": "alex",
                "display_name": "Alex"
            }))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    let admin = setup_res["token"].as_str().unwrap().to_string();

    // 1. Cloudflare DNS-only mode (proxied: false, self-signed cert for offline test).
    let lan_setup_url = format!("{base}/v1/homestead/lan-https:setUp");
    let a = agent.clone();
    let tok = admin.clone();
    let cf_res: Value = tokio::task::spawn_blocking(move || {
        a.post(&lan_setup_url)
            .set("authorization", &format!("Bearer {tok}"))
            .send_json(json!({
                "mode": "cloudflare",
                "name": "ellis",
                "domain": "example.com",
                "api_token": "cf_super_secret_token",
                "certificates": "self-signed",
                "port": 0
            }))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(cf_res["ok"], true, "{cf_res}");
    assert_eq!(cf_res["host"], "ellis.example.com");

    // Verify BOTH A records were created with proxied = false!
    {
        let recs = created_records.lock().unwrap();
        assert_eq!(recs.len(), 2, "expected host + *.apps.host A records: {recs:?}");
        for r in recs.iter() {
            assert_eq!(r["type"], "A");
            assert_eq!(r["proxied"], false, "LAN HTTPS must never proxy through Cloudflare");
        }
        assert!(recs.iter().any(|r| r["name"] == "ellis.example.com"));
        assert!(recs.iter().any(|r| r["name"] == "*.apps.ellis.example.com"));
    }

    // Verify GET redacts the Cloudflare API token cleanly.
    let get_url = format!("{base}/v1/homestead/lan-https");
    let a = agent.clone();
    let tok = admin.clone();
    let status_text: String = tokio::task::spawn_blocking(move || {
        a.get(&get_url)
            .set("authorization", &format!("Bearer {tok}"))
            .call()
            .unwrap()
            .into_string()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(!status_text.contains("cf_super_secret_token"));
    let status_json: Value = serde_json::from_str(&status_text).unwrap();
    assert_eq!(status_json["has_token"], true);

    // Disable cleans up both Cloudflare DNS A records.
    let dis_url = format!("{base}/v1/homestead/lan-https:disable");
    let a = agent.clone();
    let tok = admin.clone();
    let _: Value = tokio::task::spawn_blocking(move || {
        a.post(&dis_url)
            .set("authorization", &format!("Bearer {tok}"))
            .send_json(json!({}))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(deleted_ids.lock().unwrap().len(), 2);

    // 2. Plex-style LAN DNS helper mode dynamically assigns hostname and redacts helper token.
    let lan_setup_url = format!("{base}/v1/homestead/lan-https:setUp");
    let a = agent.clone();
    let tok = admin.clone();
    let helper_url = mock_base.clone();
    let helper_res: Value = tokio::task::spawn_blocking(move || {
        a.post(&lan_setup_url)
            .set("authorization", &format!("Bearer {tok}"))
            .send_json(json!({
                "mode": "dns_helper",
                "name": "ellis",
                "helper_url": helper_url,
                "certificates": "self-signed",
                "port": 0
            }))
            .unwrap()
            .into_json()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(helper_res["ok"], true, "{helper_res}");
    assert_eq!(helper_res["host"], "192-168-1-42.ellis.lan.homestead.app");
    let helper_port = helper_res["port"].as_u64().unwrap();
    assert_eq!(
        helper_res["origin"],
        format!("https://192-168-1-42.ellis.lan.homestead.app:{helper_port}")
    );

    let get_url = format!("{base}/v1/homestead/lan-https");
    let a = agent.clone();
    let tok = admin.clone();
    let helper_status: String = tokio::task::spawn_blocking(move || {
        a.get(&get_url)
            .set("authorization", &format!("Bearer {tok}"))
            .call()
            .unwrap()
            .into_string()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(!helper_status.contains("hlp_tok_secret_999"));
    assert!(helper_status.contains("\"has_token\":true"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn app_origin_for_host_rejects_spoofed_local_and_userinfo_hosts() {
    let dir = std::env::temp_dir().join(format!(
        "hs-origin-guard-{}",
        homestead_core::ids::random(8)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("home.db").to_string_lossy().into_owned();
    let store = Store::open(&db).unwrap();
    store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: "https://ellis.example.com".into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let mdns = homestead_hub::lan::mdns_host(&hub);

    // Matching this Homestead's own mDNS host (with valid port) rewrites to local app origin.
    assert_eq!(
        hub.app_origin_for_host("chores", Some(&format!("{mdns}:8787"))),
        format!("http://chores--{mdns}:8787")
    );
    // Arbitrary *.local host must NOT steer redirects.
    assert_eq!(
        hub.app_origin_for_host("chores", Some("evil.local:8787")),
        "https://chores.apps.ellis.example.com"
    );
    // Userinfo / non-numeric port injection must NOT steer redirects.
    assert_eq!(
        hub.app_origin_for_host("chores", Some(&format!("{mdns}:@evil.com"))),
        "https://chores.apps.ellis.example.com"
    );
    // Even matching mDNS host is ignored when the request came through the front door.
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::HOST,
        format!("{mdns}:8787").parse().unwrap(),
    );
    headers.insert("x-homestead-via-front-door", "1".parse().unwrap());
    assert_eq!(
        hub.app_origin_for_headers("chores", &headers),
        "https://chores.apps.ellis.example.com"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn documents_and_receipts_work_alone_and_together() {
    let (hub, admin) = TestHub::set_up().await;

    // 1. Install `receipts` alone — works with zero warnings even without `documents`.
    let preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(example("receipts")),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    let warnings: Vec<&Value> = preview.body["review"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["level"] == "warning")
        .collect();
    assert!(warnings.is_empty(), "receipts warnings: {warnings:?}");

    let inst = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(example("receipts")),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    // Manual HSA receipt works standalone.
    let manual = hub
        .call(
            "POST",
            "/v1/hsa_receipts",
            Some(&admin),
            &[],
            Some(json!({
                "merchant": "CVS Pharmacy",
                "service_date": "2026-05-01T12:00:00Z",
                "amount": 42.50,
                "category": "Rx",
                "status": "Stored"
            })),
        )
        .await;
    assert_eq!(manual.status, StatusCode::OK, "{}", manual.body);

    // sync-documents degrades gracefully when `documents` is not installed yet.
    let sync_before = hub
        .call(
            "POST",
            "/v1/apps/receipts:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "sync-documents"})),
        )
        .await;
    assert_eq!(sync_before.status, StatusCode::OK, "{}", sync_before.body);
    assert_eq!(sync_before.body["status"], "succeeded", "{}", sync_before.body);
    assert_eq!(sync_before.body["result"]["available"], false);

    // 2. Now install `documents` alongside `receipts` — zero warnings, zero overlap conflicts.
    let doc_preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(example("documents")),
        )
        .await;
    assert_eq!(doc_preview.status, StatusCode::OK, "{}", doc_preview.body);
    let doc_warnings: Vec<&Value> = doc_preview.body["review"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["level"] == "warning")
        .collect();
    assert!(doc_warnings.is_empty(), "documents warnings: {doc_warnings:?}");

    let doc_inst = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(example("documents")),
        )
        .await;
    assert_eq!(doc_inst.status, StatusCode::OK, "{}", doc_inst.body);

    // Upload a dummy blob for the document file reference.
    let blob_req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/pdf")
        .body(Body::from(b"%PDF-1.4 dummy receipt".to_vec()))
        .unwrap();
    let blob_res = raw(&hub, blob_req).await;
    assert_eq!(blob_res.status(), StatusCode::OK);
    let blob_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(blob_res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let blob_path = blob_json["path"].as_str().unwrap().to_string();

    // 3. Creating a medical-receipt document automatically triggers `receipts/from-document`.
    let med_doc = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Valley Dental Visit",
                "file": blob_path,
                "mime_type": "application/pdf",
                "doc_type": "medical-receipt",
                "parse_status": "parsed",
                "merchant_or_org": "Valley Dental",
                "document_date": "2026-06-15T12:00:00Z",
                "amount": 185.00,
                "category": "Dental"
            })),
        )
        .await;
    assert_eq!(med_doc.status, StatusCode::OK, "{}", med_doc.body);
    let med_doc_path = med_doc.body["path"].as_str().unwrap().to_string();

    // Wait for `receipts/from-document` trigger to stamp ext.receipts.linked_resource.
    let mut linked = Value::Null;
    for _ in 0..60 {
        let g = hub
            .call("GET", &format!("/v1/{med_doc_path}"), Some(&admin), &[], None)
            .await;
        linked = g.body["ext"]["receipts"]["linked_resource"].clone();
        if linked.is_string() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let linked_path = linked
        .as_str()
        .expect("from-document should link hsa_receipts record");
    assert!(
        linked_path.starts_with("hsa_receipts/"),
        "expected hsa_receipts/..., got {linked_path}"
    );

    let mirrored = hub
        .call("GET", &format!("/v1/{linked_path}"), Some(&admin), &[], None)
        .await;
    assert_eq!(mirrored.status, StatusCode::OK, "{}", mirrored.body);
    assert_eq!(mirrored.body["merchant"], "Valley Dental");
    assert_eq!(mirrored.body["category"], "Dental");
    assert_eq!(mirrored.body["amount"], 185.0);
    assert_eq!(mirrored.body["source_document"], med_doc_path);
    assert_eq!(mirrored.body["receipt_file"], blob_path);

    // 4. Creating a charitable-donation-receipt document automatically mirrors into charitable_receipts.
    let char_doc = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Red Cross Donation",
                "file": blob_path,
                "mime_type": "application/pdf",
                "doc_type": "charitable-donation-receipt",
                "parse_status": "parsed",
                "merchant_or_org": "American Red Cross",
                "document_date": "2026-07-04T12:00:00Z",
                "amount": 300.00,
                "tax_year": 2026,
                "organization_ein": "53-0196605",
                "goods_or_services": "No goods or services were provided."
            })),
        )
        .await;
    assert_eq!(char_doc.status, StatusCode::OK, "{}", char_doc.body);
    let char_doc_path = char_doc.body["path"].as_str().unwrap().to_string();

    let mut char_linked = Value::Null;
    for _ in 0..60 {
        let g = hub
            .call("GET", &format!("/v1/{char_doc_path}"), Some(&admin), &[], None)
            .await;
        char_linked = g.body["ext"]["receipts"]["linked_resource"].clone();
        if char_linked.is_string() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let char_linked_path = char_linked
        .as_str()
        .expect("from-document should link charitable_receipts record");
    assert!(
        char_linked_path.starts_with("charitable_receipts/"),
        "expected charitable_receipts/..., got {char_linked_path}"
    );

    let char_mirrored = hub
        .call(
            "GET",
            &format!("/v1/{char_linked_path}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(char_mirrored.status, StatusCode::OK, "{}", char_mirrored.body);
    assert_eq!(char_mirrored.body["organization"], "American Red Cross");
    assert_eq!(char_mirrored.body["amount"], 300.0);
    assert_eq!(char_mirrored.body["gift_type"], "Cash");
    assert_eq!(char_mirrored.body["source"], "Self");
    assert_eq!(char_mirrored.body["source_document"], char_doc_path);
}

#[tokio::test]
async fn task18_lazy_declarative_lens_query_rewrite_and_revert_after_v2_edits() {
    let (hub, admin) = TestHub::set_up().await;

    let reg = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "recipes",
                "type_name": "recipe",
                "id_prefix": "rp",
                "fields": [
                    { "name": "title", "kind": "string", "required": true },
                    { "name": "prep", "kind": "number", "required": true },
                    { "name": "status", "kind": "enum", "values": ["todo", "done"] }
                ]
            })),
        )
        .await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);

    let r1 = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Chili", "prep": 30, "status": "todo"})),
        )
        .await;
    assert_eq!(r1.status, StatusCode::OK, "{}", r1.body);
    let r1_id = r1.body["id"].as_str().unwrap().to_string();

    let r2 = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Toast", "prep": 5, "status": "done"})),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.body);
    let r2_id = r2.body["id"].as_str().unwrap().to_string();

    let prop = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Recipes v2: rename prep -> duration, map status, default servings",
                "summary": "Lazy bidirectional lens evolution",
                "ops": [{
                    "op": "alter_collection",
                    "collection": "recipes",
                    "spec": {
                        "name": "recipes",
                        "type_name": "recipe",
                        "id_prefix": "rp",
                        "fields": [
                            { "name": "title", "kind": "string", "required": true },
                            { "name": "duration", "kind": "number", "required": true },
                            { "name": "status", "kind": "enum", "values": ["open", "closed"] },
                            { "name": "servings", "kind": "number" }
                        ]
                    },
                    "lenses": [{
                        "kind": "declarative",
                        "ops": [
                            { "op": "rename_field", "from": "prep", "to": "duration" },
                            { "op": "map_enum", "field": "status", "forward": {"todo": "open", "done": "closed"}, "backward": {"open": "todo", "closed": "done"} },
                            { "op": "set_default", "field": "servings", "value": 4 }
                        ]
                    }]
                }]
            })),
        )
        .await;
    assert_eq!(prop.status, StatusCode::OK, "{}", prop.body);
    let pid = prop.body["id"].as_str().unwrap().to_string();
    assert_eq!(prop.body["preview"]["ops"][0]["records_validated"], 2);
    assert_eq!(prop.body["preview"]["ops"][0]["records_backfilled"], 0);
    assert_eq!(
        prop.body["preview"]["ops"][0]["sample_diffs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // SAVEPOINT preview must not have mutated the DB: r1 is still v1.
    let before_approve = hub
        .call("GET", &format!("/v1/recipes/{r1_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(before_approve.body["prep"], 30);
    assert!(before_approve.body.get("duration").is_none());

    let approved = hub
        .call(
            "POST",
            &format!("/v1/proposals/{pid}:approve"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    assert_eq!(approved.body["state"], "applied");

    // Existing v1 record projects to v2 on GET without bumping revision!
    let r1_v2 = hub
        .call("GET", &format!("/v1/recipes/{r1_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r1_v2.status, StatusCode::OK, "{}", r1_v2.body);
    assert_eq!(r1_v2.body["duration"], 30);
    assert_eq!(r1_v2.body["status"], "open");
    assert_eq!(r1_v2.body["servings"], 4);
    assert_eq!(r1_v2.etag.as_deref(), Some("\"r1\""));

    // Create a brand-new v2 record & edit r1 under v2.
    let r3 = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Pasta", "duration": 20, "status": "open", "servings": 2})),
        )
        .await;
    assert_eq!(r3.status, StatusCode::OK, "{}", r3.body);
    let r3_id = r3.body["id"].as_str().unwrap().to_string();

    let edited_r1 = hub
        .call(
            "PATCH",
            &format!("/v1/recipes/{r1_id}"),
            Some(&admin),
            &[],
            Some(json!({"title": "Spicy Chili", "duration": 35})),
        )
        .await;
    assert_eq!(edited_r1.status, StatusCode::OK, "{}", edited_r1.body);
    assert_eq!(edited_r1.body["duration"], 35);

    // CEL filter & order_by work seamlessly across mixed v1 (r2) and v2 (r1, r3) rows!
    let filtered = hub
        .call(
            "GET",
            "/v1/recipes?filter=duration%20%3E%3D%2020%20%26%26%20status%20%3D%3D%20%22open%22&order_by=-duration",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(filtered.status, StatusCode::OK, "{}", filtered.body);
    let results = filtered.body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["title"], "Spicy Chili");
    assert_eq!(results[1]["title"], "Pasta");

    let closed = hub
        .call(
            "GET",
            "/v1/recipes?filter=status%20%3D%3D%20%22closed%22",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(closed.status, StatusCode::OK, "{}", closed.body);
    assert_eq!(closed.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(closed.body["results"][0]["id"], r2_id);

    let hist = hub
        .call("GET", "/v1/types/recipes/history", Some(&admin), &[], None)
        .await;
    assert_eq!(hist.status, StatusCode::OK, "{}", hist.body);
    assert_eq!(hist.body["schema_version"], 2);
    assert_eq!(hist.body["history"].as_array().unwrap().len(), 1);
    assert_eq!(hist.body["history"][0]["proposal_id"], pid);

    // Revert succeeds EVEN AFTER post-migration v2 edits and new v2 creates!
    let reverted = hub
        .call(
            "POST",
            &format!("/v1/proposals/{pid}:revert"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(reverted.status, StatusCode::OK, "{}", reverted.body);
    assert_eq!(reverted.body["state"], "reverted");

    let r1_reverted = hub
        .call("GET", &format!("/v1/recipes/{r1_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r1_reverted.body["title"], "Spicy Chili");
    assert_eq!(r1_reverted.body["prep"], 35);
    assert_eq!(r1_reverted.body["status"], "todo");

    let r3_reverted = hub
        .call("GET", &format!("/v1/recipes/{r3_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r3_reverted.body["title"], "Pasta");
    assert_eq!(r3_reverted.body["prep"], 20);
    assert_eq!(r3_reverted.body["status"], "todo");

    let r2_reverted = hub
        .call("GET", &format!("/v1/recipes/{r2_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r2_reverted.body["prep"], 5);
    assert_eq!(r2_reverted.body["status"], "done");
    assert_eq!(r2_reverted.etag.as_deref(), Some("\"r1\""));
}

#[tokio::test]
async fn task18_additive_js_lens_lazy_and_backfill_with_revert() {
    let (hub, admin) = TestHub::set_up().await;

    let reg = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "recipes",
                "type_name": "recipe",
                "id_prefix": "rp",
                "fields": [
                    { "name": "title", "kind": "string", "required": true },
                    { "name": "prep_time", "kind": "string" }
                ]
            })),
        )
        .await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);

    let r1 = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Quick Salad", "prep_time": "15 min"})),
        )
        .await;
    let r1_id = r1.body["id"].as_str().unwrap().to_string();
    let _r2 = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Roast", "prep_time": "45 min"})),
        )
        .await;

    let v2_spec = json!({
        "name": "recipes",
        "type_name": "recipe",
        "id_prefix": "rp",
        "fields": [
            { "name": "title", "kind": "string", "required": true },
            { "name": "prep_time", "kind": "string" },
            { "name": "prep_time_minutes", "kind": "number" }
        ]
    });

    // Rejects declaring an existing field in `target_fields`.
    let bad_target = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Bad overwrite",
                "ops": [{
                    "op": "alter_collection",
                    "collection": "recipes",
                    "spec": v2_spec,
                    "lenses": [{
                        "kind": "js_additive",
                        "target_fields": ["prep_time"],
                        "script": "export function compute(r) { return { prep_time: '0' }; }"
                    }]
                }]
            })),
        )
        .await;
    assert_eq!(bad_target.status, StatusCode::BAD_REQUEST, "{}", bad_target.body);

    // Rejects returning a disallowed source field at runtime.
    let bad_runtime = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Bad runtime return",
                "ops": [{
                    "op": "alter_collection",
                    "collection": "recipes",
                    "spec": v2_spec,
                    "lenses": [{
                        "kind": "js_additive",
                        "target_fields": ["prep_time_minutes"],
                        "script": "export function compute(r) { return { prep_time: 'hacked', prep_time_minutes: 10 }; }"
                    }]
                }]
            })),
        )
        .await;
    assert_eq!(bad_runtime.status, StatusCode::BAD_REQUEST, "{}", bad_runtime.body);

    // Lazy mode (`backfill: false`): computes on read, blocks filter until backfilled.
    let lazy_prop = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Add prep_time_minutes (lazy)",
                "ops": [{
                    "op": "alter_collection",
                    "collection": "recipes",
                    "spec": v2_spec,
                    "lenses": [{
                        "kind": "js_additive",
                        "target_fields": ["prep_time_minutes"],
                        "script": "export function compute(r) { return { prep_time_minutes: parseInt(r.prep_time || '0', 10) }; }",
                        "backfill": false
                    }]
                }]
            })),
        )
        .await;
    assert_eq!(lazy_prop.status, StatusCode::OK, "{}", lazy_prop.body);
    let lazy_pid = lazy_prop.body["id"].as_str().unwrap().to_string();
    let lazy_app = hub
        .call(
            "POST",
            &format!("/v1/proposals/{lazy_pid}:approve"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(lazy_app.body["state"], "applied");

    let got = hub
        .call("GET", &format!("/v1/recipes/{r1_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(got.body["prep_time"], "15 min", "got.body = {}", got.body);
    assert_eq!(
        got.body["prep_time_minutes"], 15,
        "lazy_app = {} got.body = {}",
        lazy_app.body, got.body
    );

    let unbackfilled_filter = hub
        .call(
            "GET",
            "/v1/recipes?filter=prep_time_minutes%20%3E%3D%2020",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(
        unbackfilled_filter.status,
        StatusCode::PRECONDITION_FAILED,
        "{}",
        unbackfilled_filter.body
    );

    let rev_lazy = hub
        .call(
            "POST",
            &format!("/v1/proposals/{lazy_pid}:revert"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(rev_lazy.body["state"], "reverted");

    let bf_prop = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Add prep_time_minutes (backfill)",
                "ops": [{
                    "op": "alter_collection",
                    "collection": "recipes",
                    "spec": v2_spec,
                    "lenses": [{
                        "kind": "js_additive",
                        "target_fields": ["prep_time_minutes"],
                        "script": "export function compute(r) { return { prep_time_minutes: parseInt(r.prep_time || '0', 10) }; }",
                        "backfill": true
                    }]
                }]
            })),
        )
        .await;
    assert_eq!(bf_prop.status, StatusCode::OK, "{}", bf_prop.body);
    let bf_pid = bf_prop.body["id"].as_str().unwrap().to_string();
    let bf_app = hub
        .call(
            "POST",
            &format!("/v1/proposals/{bf_pid}:approve"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(bf_app.body["state"], "applied");

    let filtered = hub
        .call(
            "GET",
            "/v1/recipes?filter=prep_time_minutes%20%3E%3D%2020",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(filtered.status, StatusCode::OK, "{}", filtered.body);
    assert_eq!(filtered.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(filtered.body["results"][0]["title"], "Roast");

    let rev_bf = hub
        .call(
            "POST",
            &format!("/v1/proposals/{bf_pid}:revert"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(rev_bf.body["state"], "reverted");
    let after_rev = hub
        .call("GET", &format!("/v1/recipes/{r1_id}"), Some(&admin), &[], None)
        .await;
    assert_eq!(after_rev.body["prep_time"], "15 min");
    assert!(after_rev.body.get("prep_time_minutes").is_none());
}

#[tokio::test]
async fn task18_privacy_blast_radius_and_proposal_amendment() {
    let (hub, admin) = TestHub::set_up().await;

    let _ = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "recipes",
                "type_name": "recipe",
                "id_prefix": "rp",
                "fields": [
                    { "name": "title", "kind": "string", "required": true },
                    { "name": "prep", "kind": "number" }
                ]
            })),
        )
        .await;
    let _ = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Secret Family Sauce", "prep": 12})),
        )
        .await;

    let _ = hub
        .call(
            "POST",
            "/v1/apps?id=meal-planner",
            Some(&admin),
            &[],
            Some(json!({"display_name": "Meal Planner", "scopes": ["recipes:read"]})),
        )
        .await;
    let _ = hub
        .call(
            "POST",
            "/v1/bindings",
            Some(&admin),
            &[],
            Some(json!({
                "app_id": "meal-planner",
                "app_collection": "meals",
                "schema_version": 1,
                "target_collection": "recipes",
                "field_map": { "minutes": "prep" }
            })),
        )
        .await;

    let _ = hub
        .call(
            "POST",
            "/v1/apps?id=builder-agent",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Builder Agent",
                "scopes": ["schema:read", "sandboxes:write", "proposals:write"]
            })),
        )
        .await;
    let tok = hub
        .call(
            "POST",
            "/v1/apps/builder-agent:issueToken",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    let agent_token = tok.body["token"].as_str().unwrap().to_string();

    let alter_op = json!({
        "op": "alter_collection",
        "collection": "recipes",
        "spec": {
            "name": "recipes",
            "type_name": "recipe",
            "id_prefix": "rp",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "duration", "kind": "number" }
            ]
        },
        "lenses": [{
            "kind": "declarative",
            "ops": [{ "op": "rename_field", "from": "prep", "to": "duration" }]
        }]
    });

    let created = hub
        .call(
            "POST",
            "/v1/proposals",
            Some(&agent_token),
            &[],
            Some(json!({
                "title": "Rename prep -> duration",
                "ops": [alter_op.clone()]
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let pid = created.body["id"].as_str().unwrap().to_string();
    assert_eq!(
        created.body["preview"]["ops"][0]["sample_diffs"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "agent without read scope must never see household records"
    );
    let blast = created.body["preview"]["blast_radius"].as_array().unwrap();
    assert_eq!(blast.len(), 1);
    assert_eq!(blast[0]["app_id"], "meal-planner");

    let as_admin = hub
        .call("GET", &format!("/v1/proposals/{pid}"), Some(&admin), &[], None)
        .await;
    let diffs = as_admin.body["preview"]["ops"][0]["sample_diffs"]
        .as_array()
        .unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0]["before"]["title"], "Secret Family Sauce");
    assert_eq!(diffs[0]["after"]["duration"], 12);

    let amended = hub
        .call(
            "PATCH",
            &format!("/v1/proposals/{pid}"),
            Some(&agent_token),
            &[],
            Some(json!({
                "title": "Rename prep -> duration + update meal-planner binding",
                "ops": [
                    alter_op,
                    {
                        "op": "upsert_binding",
                        "binding": {
                            "app_id": "meal-planner",
                            "app_collection": "meals",
                            "schema_version": 1,
                            "target_collection": "recipes",
                            "field_map": { "minutes": "duration" }
                        }
                    }
                ]
            })),
        )
        .await;
    assert_eq!(amended.status, StatusCode::OK, "{}", amended.body);
    assert_eq!(amended.body["kind"], "composite");
    assert_eq!(amended.body["preview"]["op_count"], 2);

    let approved = hub
        .call(
            "POST",
            &format!("/v1/proposals/{pid}:approve"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(approved.body["state"], "applied");
}

#[tokio::test]
async fn task18_mcp_sandbox_test_proposal_and_propose() {
    let (hub, admin) = TestHub::set_up().await;

    let _ = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "workouts",
                "type_name": "workout",
                "id_prefix": "wk",
                "fields": [
                    { "name": "kind", "kind": "string", "required": true },
                    { "name": "mins", "kind": "number" }
                ]
            })),
        )
        .await;

    let sb = hub
        .call(
            "POST",
            "/mcp",
            Some(&admin),
            &[],
            Some(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "create_sandbox", "arguments": {} }
            })),
        )
        .await;
    assert_eq!(sb.status, StatusCode::OK, "{}", sb.body);
    let sb_text = sb.body["result"]["content"][0]["text"].as_str().unwrap();
    let sb_json: Value = serde_json::from_str(sb_text).unwrap();
    let sb_id = sb_json["id"].as_str().unwrap().to_string();

    let _ = hub
        .call(
            "POST",
            "/mcp",
            Some(&admin),
            &[],
            Some(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_call",
                    "arguments": {
                        "sandbox": sb_id,
                        "method": "POST",
                        "path": "/v1/workouts",
                        "body": { "kind": "run", "mins": 25 }
                    }
                }
            })),
        )
        .await;

    let ops = json!([{
        "op": "alter_collection",
        "collection": "workouts",
        "spec": {
            "name": "workouts",
            "type_name": "workout",
            "id_prefix": "wk",
            "fields": [
                { "name": "kind", "kind": "string", "required": true },
                { "name": "duration_minutes", "kind": "number" }
            ]
        },
        "lenses": [{
            "kind": "declarative",
            "ops": [{ "op": "rename_field", "from": "mins", "to": "duration_minutes" }]
        }]
    }]);

    let tested = hub
        .call(
            "POST",
            "/mcp",
            Some(&admin),
            &[],
            Some(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_test_proposal",
                    "arguments": {
                        "sandbox": sb_id,
                        "ops": ops,
                        "apply": true
                    }
                }
            })),
        )
        .await;
    assert_eq!(tested.status, StatusCode::OK, "{}", tested.body);
    let tested_json: Value =
        serde_json::from_str(tested.body["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(tested_json["applied"], true);

    let proposed = hub
        .call(
            "POST",
            "/mcp",
            Some(&admin),
            &[],
            Some(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "propose",
                    "arguments": {
                        "title": "Rename mins -> duration_minutes",
                        "summary": "Verified in sandbox",
                        "ops": ops
                    }
                }
            })),
        )
        .await;
    assert_eq!(proposed.status, StatusCode::OK, "{}", proposed.body);
    let prop_json: Value =
        serde_json::from_str(proposed.body["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(prop_json["state"], "open");
    assert_eq!(prop_json["kind"], "schema_migration");
}

#[tokio::test]
async fn people_and_recipes_examples_install_and_work() {
    let (hub, admin) = TestHub::set_up().await;

    // Install People example and exercise contacts, households, and relationships.
    let r = hub
        .call(
            "POST",
            "/v1/apps:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "people"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["id"], "people");

    let c1 = hub
        .call(
            "POST",
            "/v1/contacts",
            Some(&admin),
            &[],
            Some(json!({
                "name": "Sam Rivera",
                "aliases": ["Sammy"],
                "email": "sam@example.com",
                "favorite": true
            })),
        )
        .await;
    assert_eq!(c1.status, StatusCode::OK, "{}", c1.body);
    let c1_path = c1.body["path"].as_str().unwrap().to_string();

    let c2 = hub
        .call(
            "POST",
            "/v1/contacts",
            Some(&admin),
            &[],
            Some(json!({"name": "Alex Rivera"})),
        )
        .await;
    assert_eq!(c2.status, StatusCode::OK, "{}", c2.body);
    let c2_path = c2.body["path"].as_str().unwrap().to_string();

    let hh = hub
        .call(
            "POST",
            "/v1/households",
            Some(&admin),
            &[],
            Some(json!({
                "name": "Rivera Home",
                "members": [c1_path, c2_path],
                "line1": "123 Maple St",
                "city": "Portland",
                "state": "OR",
                "wifi_network": "RiveraGuest"
            })),
        )
        .await;
    assert_eq!(hh.status, StatusCode::OK, "{}", hh.body);

    let rel = hub
        .call(
            "POST",
            "/v1/person_relationships",
            Some(&admin),
            &[],
            Some(json!({
                "person_a": c1_path,
                "person_b": c2_path,
                "kind": "partner"
            })),
        )
        .await;
    assert_eq!(rel.status, StatusCode::OK, "{}", rel.body);

    // Install Recipes example and exercise recipes, cookbooks, logs, and extract handler.
    let r = hub
        .call(
            "POST",
            "/v1/apps:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "recipes"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["id"], "recipes");

    let rec = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Garlic Butter Pasta",
                "prep_time": "10 mins",
                "cook_time": "15 mins",
                "servings": "4 servings",
                "tags": ["weeknight", "pasta"],
                "parsed_ingredients": [
                    {"item": "spaghetti", "qty": 1, "unit": "lb", "raw": "1 lb spaghetti"},
                    {"item": "butter", "qty": 3, "unit": "tbsp", "raw": "3 tbsp butter"}
                ],
                "steps": ["Boil pasta.", "Toss with garlic butter."]
            })),
        )
        .await;
    assert_eq!(rec.status, StatusCode::OK, "{}", rec.body);
    let rec_path = rec.body["path"].as_str().unwrap().to_string();

    let cb = hub
        .call(
            "POST",
            "/v1/cookbooks",
            Some(&admin),
            &[],
            Some(json!({
                "name": "Weeknight Dinners",
                "recipes": [rec_path]
            })),
        )
        .await;
    assert_eq!(cb.status, StatusCode::OK, "{}", cb.body);

    let log = hub
        .call(
            "POST",
            "/v1/recipe_logs",
            Some(&admin),
            &[],
            Some(json!({
                "recipe": rec_path,
                "date": "2026-11-24T18:00:00Z",
                "rating": 5,
                "success": true,
                "notes": "Great quick dinner"
            })),
        )
        .await;
    assert_eq!(log.status, StatusCode::OK, "{}", log.body);

    // Running extract handler when AI is off should succeed with graceful skip.
    let run = hub
        .call(
            "POST",
            "/v1/apps/recipes:runHandler",
            Some(&admin),
            &[],
            Some(json!({
                "handler": "extract",
                "input": {"text": "Toast\n1 slice bread\n1. Toast bread."}
            })),
        )
        .await;
    assert_eq!(run.status, StatusCode::OK, "{}", run.body);
    assert_eq!(run.body["status"], "succeeded", "{}", run.body);
    assert_eq!(run.body["result"]["skipped"], "ai_unavailable", "{}", run.body);
}

#[tokio::test]
async fn family_photo_sharing_groups_grants_capabilities_blobs_sync_and_invites() {
    let (hub, admin) = TestHub::set_up().await;

    // Give admin an email so we can assert guest `people` projection strips PII.
    let r = hub
        .call(
            "PATCH",
            "/v1/people/alex",
            Some(&admin),
            &[],
            Some(json!({"email": "mom@ellis.example", "phone": "555-0100"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Add household kid (member) and aunt (guest for reparenting check).
    let kid = hub.person(&admin, "kid", "member").await;
    let _aunt_tok = hub.person(&admin, "aunt", "guest").await;
    let _grandpa_tok = hub.person(&admin, "grandpa", "guest").await;

    // Install family-photos app with AccessPolicy (member_default: none, 2-hop inheritance, capabilities, roles).
    let manifest = json!({
        "display_name": "Family Photos",
        "description": "Private family albums and journals",
        "permissions": [
            "albums:write",
            "photos:write",
            "comments:write",
            "people:read",
            "blobs:write",
            "grants:manage",
            "groups:write",
            "invites:create_guest"
        ],
        "collections": [
            {
                "name": "albums",
                "type_name": "album",
                "id_prefix": "al",
                "fields": [{"name": "title", "kind": "string", "required": true}]
            },
            {
                "name": "photos",
                "type_name": "photo",
                "id_prefix": "ph",
                "fields": [
                    {"name": "album", "kind": "reference", "collection": "albums", "required": true},
                    {"name": "blob", "kind": "reference", "collection": "blobs", "required": true},
                    {"name": "caption", "kind": "string"}
                ]
            },
            {
                "name": "comments",
                "type_name": "comment",
                "id_prefix": "cm",
                "fields": [
                    {"name": "photo", "kind": "reference", "collection": "photos", "required": true},
                    {"name": "body", "kind": "string", "required": true}
                ]
            }
        ],
        "access": {
            "member_default": "none",
            "inheritance": [
                { "collection": "photos", "via_field": "album", "target": "albums" },
                { "collection": "comments", "via_field": "photo", "target": "photos" }
            ],
            "capabilities": [
                { "id": "save_photo", "display_name": "Save photos", "default": false },
                { "id": "screenshot", "display_name": "Allow screenshots", "default": false }
            ],
            "roles": {
                "viewer": {
                    "display_name": "View only",
                    "records": {
                        "albums": ["read"],
                        "photos": ["read"],
                        "comments": ["read"]
                    },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false, "screenshot": false }
                },
                "commenter": {
                    "display_name": "View & comment",
                    "records": {
                        "albums": ["read"],
                        "photos": ["read"],
                        "comments": ["read", "create", "update_own", "delete_own"]
                    },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false, "screenshot": false }
                },
                "editor": {
                    "display_name": "Manage album",
                    "records": {
                        "albums": ["read", "update", "share"],
                        "photos": ["read", "create", "update", "delete"],
                        "comments": ["read", "create", "update", "delete"]
                    },
                    "blobs": "write_referenced",
                    "default_capabilities": { "save_photo": true, "screenshot": true }
                }
            }
        },
        "pages": {"entry": "index.html"}
    });
    install(
        &hub,
        &admin,
        bundle("family-photos", "1.0.0", manifest, &[("index.html", "<h1>Photos</h1>")]),
    )
    .await;

    // Verify member_default was initialized to "none" on albums/photos/comments.
    let t_al = hub.call("GET", "/v1/types/albums", Some(&admin), &[], None).await;
    assert_eq!(t_al.status, StatusCode::OK, "{}", t_al.body);
    assert_eq!(t_al.body["member_default"], "none");

    // Mom creates 3 albums & uploads 3 blobs (summer photo, private photo, unrelated tax PDF).
    let al_summer = hub
        .call("POST", "/v1/albums?id=al-summer", Some(&admin), &[], Some(json!({"title": "Summer"})))
        .await;
    assert_eq!(al_summer.status, StatusCode::OK, "{}", al_summer.body);
    assert_eq!(al_summer.body["created_by"], "people/alex");
    let al_bath = hub
        .call("POST", "/v1/albums?id=al-bath", Some(&admin), &[], Some(json!({"title": "Bath"})))
        .await;
    assert_eq!(al_bath.status, StatusCode::OK, "{}", al_bath.body);
    let al_priv = hub
        .call("POST", "/v1/albums?id=al-priv", Some(&admin), &[], Some(json!({"title": "Private"})))
        .await;
    assert_eq!(al_priv.status, StatusCode::OK, "{}", al_priv.body);

    let upload = |tok: &str, ct: &str, bytes: &'static [u8]| {
        let router = hub.0.clone();
        let auth = format!("Bearer {tok}");
        let ct = ct.to_string();
        async move {
            let req = Request::builder()
                .method("POST")
                .uri("/v1/blobs")
                .header("authorization", auth)
                .header("content-type", ct)
                .body(Body::from(bytes))
                .unwrap();
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = res.into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice::<Value>(&body).unwrap()
        }
    };
    let b_summer = upload(&admin, "image/jpeg", b"summer-bytes").await;
    let b_priv = upload(&admin, "image/jpeg", b"private-bytes").await;
    let b_tax = upload(&admin, "application/pdf", b"tax-secret").await;

    let ph_summer = hub
        .call(
            "POST",
            "/v1/photos?id=ph-summer",
            Some(&admin),
            &[],
            Some(json!({"album": "albums/al-summer", "blob": b_summer["path"], "caption": "Beach"})),
        )
        .await;
    assert_eq!(ph_summer.status, StatusCode::OK, "{}", ph_summer.body);
    let ph_priv = hub
        .call(
            "POST",
            "/v1/photos?id=ph-priv",
            Some(&admin),
            &[],
            Some(json!({"album": "albums/al-priv", "blob": b_priv["path"]})),
        )
        .await;
    assert_eq!(ph_priv.status, StatusCode::OK, "{}", ph_priv.body);

    // Kid (member) sees 0 albums because member_default is "none"!
    let kid_albums = hub.call("GET", "/v1/albums", Some(&kid), &[], None).await;
    assert_eq!(kid_albums.status, StatusCode::OK, "{}", kid_albums.body);
    assert_eq!(kid_albums.body["results"].as_array().unwrap().len(), 0);
    // Flip member_default to read -> Kid sees albums -> flip back to none!
    let flip = hub
        .call("PATCH", "/v1/types/albums", Some(&admin), &[], Some(json!({"member_default": "read"})))
        .await;
    assert_eq!(flip.status, StatusCode::OK, "{}", flip.body);
    let kid_albums2 = hub.call("GET", "/v1/albums", Some(&kid), &[], None).await;
    assert_eq!(kid_albums2.body["results"].as_array().unwrap().len(), 3);
    let flip_back = hub
        .call("PATCH", "/v1/types/albums", Some(&admin), &[], Some(json!({"member_default": "none"})))
        .await;
    assert_eq!(flip_back.status, StatusCode::OK);

    // Mom creates Grandparents group with Grandpa.
    let gp = hub
        .call(
            "POST",
            "/v1/groups?id=gp-grandparents",
            Some(&admin),
            &[],
            Some(json!({"display_name": "Grandparents", "members": ["people/grandpa"]})),
        )
        .await;
    assert_eq!(gp.status, StatusCode::OK, "{}", gp.body);

    // Mint an admin-delegated app token for Mom via POST /v1/invites (app-scoped) + :claimForApp.
    let mom_inv = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({
                "person": "people/alex",
                "app": "apps/family-photos",
                "max_devices": 2
            })),
        )
        .await;
    assert_eq!(mom_inv.status, StatusCode::OK, "{}", mom_inv.body);
    let mom_app_claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{}:claimForApp", mom_inv.body["id"].as_str().unwrap()),
            None,
            &[],
            Some(json!({"secret": mom_inv.body["secret"], "device_name": "Mom iPhone"})),
        )
        .await;
    assert_eq!(mom_app_claim.status, StatusCode::OK, "{}", mom_app_claim.body);
    let mom_app_tok = mom_app_claim.body["access_token"].as_str().unwrap().to_string();

    // App calling :inviteGuest CANNOT pass role=admin!
    let bad_invite = hub
        .call(
            "POST",
            "/v1/apps/family-photos:inviteGuest",
            Some(&mom_app_tok),
            &[],
            Some(json!({"display_name": "Rogue", "role": "admin"})),
        )
        .await;
    assert_eq!(bad_invite.status, StatusCode::BAD_REQUEST, "{}", bad_invite.body);

    // Mom invites Grandma from inside the app: creates guest person, adds to Grandparents group,
    // sets Grandma's per-person app default save_photo=true, screenshot=false.
    let gm_inv = hub
        .call(
            "POST",
            "/v1/apps/family-photos:inviteGuest",
            Some(&mom_app_tok),
            &[],
            Some(json!({
                "id": "grandma",
                "display_name": "Grandma",
                "groups": ["groups/gp-grandparents"],
                "app_capabilities": { "save_photo": true, "screenshot": false }
            })),
        )
        .await;
    assert_eq!(gm_inv.status, StatusCode::OK, "{}", gm_inv.body);
    assert_eq!(gm_inv.body["person"]["role"], "guest");
    let gm_inv_id = gm_inv.body["invite"]["id"].as_str().unwrap().to_string();
    let gm_inv_secret = gm_inv.body["secret"].as_str().unwrap().to_string();

    // Invite Grandpa to the same app (existing person).
    let gp_inv = hub
        .call(
            "POST",
            "/v1/apps/family-photos:inviteGuest",
            Some(&mom_app_tok),
            &[],
            Some(json!({ "person": "people/grandpa" })),
        )
        .await;
    assert_eq!(gp_inv.status, StatusCode::OK, "{}", gp_inv.body);
    let gp_inv_id = gp_inv.body["invite"]["id"].as_str().unwrap().to_string();
    let gp_inv_secret = gp_inv.body["secret"].as_str().unwrap().to_string();

    // Grandma & Grandpa remotely claim their app invites with NO browser sign-in!
    let gm_claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{gm_inv_id}:claimForApp"),
            None,
            &[],
            Some(json!({"secret": gm_inv_secret, "device_name": "Grandma iPad"})),
        )
        .await;
    assert_eq!(gm_claim.status, StatusCode::OK, "{}", gm_claim.body);
    let _grandma_initial_tok = gm_claim.body["access_token"].as_str().unwrap().to_string();
    let grandma_refresh = gm_claim.body["refresh_token"].as_str().unwrap().to_string();
    let grandma_cid = gm_claim.body["client_id"].as_str().unwrap().to_string();

    // Verify token refresh works for claimed guest app connection!
    let refresh_req = Request::builder()
        .method("POST")
        .uri("/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(format!(
            "grant_type=refresh_token&refresh_token={grandma_refresh}&client_id={grandma_cid}"
        )))
        .unwrap();
    let refresh_res = raw(&hub, refresh_req).await;
    assert_eq!(refresh_res.status(), StatusCode::OK);
    let refreshed: Value =
        serde_json::from_slice(&refresh_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let grandma_tok = refreshed["access_token"].as_str().unwrap().to_string();
    assert!(!grandma_tok.is_empty());

    let gp_claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{gp_inv_id}:claimForApp"),
            None,
            &[],
            Some(json!({"secret": gp_inv_secret, "device_name": "Grandpa iPhone"})),
        )
        .await;
    assert_eq!(gp_claim.status, StatusCode::OK, "{}", gp_claim.body);
    let grandpa_tok = gp_claim.body["access_token"].as_str().unwrap().to_string();

    // Check sessions/current reports acting_for_role = "guest".
    let sess = hub
        .call("GET", "/v1/sessions/current", Some(&grandma_tok), &[], None)
        .await;
    assert_eq!(sess.status, StatusCode::OK, "{}", sess.body);
    assert_eq!(sess.body["acting_for"], "people/grandma");
    assert_eq!(sess.body["acting_for_role"], "guest");
    assert_eq!(sess.body["acting_for_display_name"], "Grandma");

    // Before sharing any album, Grandma gets empty list (200 []) instead of 403!
    let empty_al = hub.call("GET", "/v1/albums", Some(&grandma_tok), &[], None).await;
    assert_eq!(empty_al.status, StatusCode::OK, "{}", empty_al.body);
    assert_eq!(empty_al.body["results"].as_array().unwrap().len(), 0);

    // Mom shares Summer with Grandparents as commenter (no cap overrides -> inherits person default)
    // and Bath as viewer with explicit save_photo: false override.
    let g_summer = hub
        .call(
            "POST",
            "/v1/grants",
            Some(&mom_app_tok),
            &[],
            Some(json!({
                "grantee": "groups/gp-grandparents",
                "target": "albums/al-summer",
                "role": "commenter"
            })),
        )
        .await;
    assert_eq!(g_summer.status, StatusCode::OK, "{}", g_summer.body);
    let summer_grant_id = g_summer.body["id"].as_str().unwrap().to_string();

    let g_bath = hub
        .call(
            "POST",
            "/v1/grants",
            Some(&mom_app_tok),
            &[],
            Some(json!({
                "grantee": "groups/gp-grandparents",
                "target": "albums/al-bath",
                "role": "viewer",
                "capabilities": { "save_photo": false }
            })),
        )
        .await;
    assert_eq!(g_bath.status, StatusCode::OK, "{}", g_bath.body);

    // Check Grandma's and Grandpa's GET /v1/permissions!
    let gm_perms = hub
        .call("GET", "/v1/permissions", Some(&grandma_tok), &[], None)
        .await;
    assert_eq!(gm_perms.status, StatusCode::OK, "{}", gm_perms.body);
    assert_eq!(gm_perms.body["app_capabilities"]["save_photo"], true);
    assert_eq!(gm_perms.body["app_capabilities"]["screenshot"], false);
    assert_eq!(gm_perms.body["targets"]["albums/al-summer"]["capabilities"]["save_photo"], true);
    assert_eq!(gm_perms.body["targets"]["albums/al-bath"]["capabilities"]["save_photo"], false);

    let gp_perms = hub
        .call("GET", "/v1/permissions", Some(&grandpa_tok), &[], None)
        .await;
    assert_eq!(gp_perms.status, StatusCode::OK, "{}", gp_perms.body);
    assert_eq!(gp_perms.body["targets"]["albums/al-summer"]["capabilities"]["save_photo"], false);

    // Grandma sees Summer & Bath albums, ONLY ph-summer photo, and gets 404 on ph-priv!
    let gm_photos = hub.call("GET", "/v1/photos", Some(&grandma_tok), &[], None).await;
    assert_eq!(gm_photos.status, StatusCode::OK, "{}", gm_photos.body);
    let photo_ids: Vec<&str> = gm_photos.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(photo_ids, vec!["ph-summer"]);
    let priv_get = hub
        .call("GET", "/v1/photos/ph-priv", Some(&grandma_tok), &[], None)
        .await;
    assert_eq!(priv_get.status, StatusCode::NOT_FOUND, "{}", priv_get.body);

    // Grandma cannot delete Mom's photo (403).
    let del_ph = hub
        .call("DELETE", "/v1/photos/ph-summer", Some(&grandma_tok), &[], None)
        .await;
    assert_eq!(del_ph.status, StatusCode::FORBIDDEN, "{}", del_ph.body);

    // Grandma creates a comment (2-hop inheritance: comments -> photos -> albums)!
    let cm = hub
        .call(
            "POST",
            "/v1/comments?id=cm1",
            Some(&grandma_tok),
            &[],
            Some(json!({"photo": "photos/ph-summer", "body": "So sweet!"})),
        )
        .await;
    assert_eq!(cm.status, StatusCode::OK, "{}", cm.body);
    assert_eq!(cm.body["created_by"], "people/grandma");

    // Grandma can update her own comment; Grandpa can read it but gets 403 on update/delete!
    let gm_edit = hub
        .call(
            "PATCH",
            "/v1/comments/cm1",
            Some(&grandma_tok),
            &[],
            Some(json!({"body": "So sweet!!"})),
        )
        .await;
    assert_eq!(gm_edit.status, StatusCode::OK, "{}", gm_edit.body);
    let gp_read = hub
        .call("GET", "/v1/comments/cm1", Some(&grandpa_tok), &[], None)
        .await;
    assert_eq!(gp_read.status, StatusCode::OK, "{}", gp_read.body);
    let gp_edit = hub
        .call(
            "PATCH",
            "/v1/comments/cm1",
            Some(&grandpa_tok),
            &[],
            Some(json!({"body": "Hacked"})),
        )
        .await;
    assert_eq!(gp_edit.status, StatusCode::FORBIDDEN, "{}", gp_edit.body);

    // Blob isolation: Grandma downloads b_summer (200), gets 404 on b_priv and b_tax!
    let dl = |tok: &str, blob_id: &str| {
        let router = hub.0.clone();
        let auth = format!("Bearer {tok}");
        let uri = format!("/v1/blobs/{blob_id}:download");
        async move {
            let req = Request::builder()
                .method("GET")
                .uri(&uri)
                .header("authorization", auth)
                .body(Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap().status()
        }
    };
    assert_eq!(dl(&grandma_tok, b_summer["id"].as_str().unwrap()).await, StatusCode::OK);
    assert_eq!(dl(&grandma_tok, b_priv["id"].as_str().unwrap()).await, StatusCode::NOT_FOUND);
    assert_eq!(dl(&grandma_tok, b_tax["id"].as_str().unwrap()).await, StatusCode::NOT_FOUND);

    // Guest `people` projection: Grandma sees herself & Alex (creator of Summer/ph-summer),
    // does NOT see Kid, and Alex's email/phone/role are stripped!
    let gm_people = hub.call("GET", "/v1/people", Some(&grandma_tok), &[], None).await;
    assert_eq!(gm_people.status, StatusCode::OK, "{}", gm_people.body);
    let people_arr = gm_people.body["results"].as_array().unwrap();
    let pids: Vec<&str> = people_arr.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert!(pids.contains(&"grandma"), "{pids:?}");
    assert!(pids.contains(&"alex"), "{pids:?}");
    assert!(!pids.contains(&"kid"), "kid should not leak to guest: {pids:?}");
    let alex_proj = people_arr.iter().find(|p| p["id"] == "alex").unwrap();
    assert!(alex_proj.get("email").is_none(), "email must be stripped: {alex_proj}");
    assert!(alex_proj.get("phone").is_none(), "phone must be stripped: {alex_proj}");
    assert!(alex_proj.get("role").is_none(), "role must be stripped: {alex_proj}");

    // Reparenting guard: Aunt is editor on al-summer, viewer on al-bath -> moving ph-summer to al-bath is 403!
    let aunt_inv = hub
        .call(
            "POST",
            "/v1/apps/family-photos:inviteGuest",
            Some(&mom_app_tok),
            &[],
            Some(json!({
                "person": "people/aunt",
                "grants": [
                    { "target": "albums/al-summer", "role": "editor" },
                    { "target": "albums/al-bath", "role": "viewer" }
                ]
            })),
        )
        .await;
    assert_eq!(aunt_inv.status, StatusCode::OK, "{}", aunt_inv.body);
    let aunt_claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{}:claimForApp", aunt_inv.body["invite"]["id"].as_str().unwrap()),
            None,
            &[],
            Some(json!({"secret": aunt_inv.body["secret"]})),
        )
        .await;
    let aunt_app_tok = aunt_claim.body["access_token"].as_str().unwrap().to_string();
    let move_ph = hub
        .call(
            "PATCH",
            "/v1/photos/ph-summer",
            Some(&aunt_app_tok),
            &[],
            Some(json!({"album": "albums/al-bath"})),
        )
        .await;
    assert_eq!(move_ph.status, StatusCode::FORBIDDEN, "{}", move_ph.body);

    // Sync invalidation: record Grandma's cursor, Mom revokes Grandparents grant on Summer ->
    // Grandma's /v1/changes emits `op: "reset"` and /v1/photos is immediately empty!
    let cur = hub.call("GET", "/v1/changes", Some(&grandma_tok), &[], None).await;
    assert_eq!(cur.status, StatusCode::OK, "{}", cur.body);
    let since = cur.body["next_cursor"].as_str().unwrap().to_string();

    let rev = hub
        .call("DELETE", &format!("/v1/grants/{summer_grant_id}"), Some(&mom_app_tok), &[], None)
        .await;
    assert_eq!(rev.status, StatusCode::OK, "{}", rev.body);

    let feed = hub
        .call("GET", &format!("/v1/changes?since={since}"), Some(&grandma_tok), &[], None)
        .await;
    assert_eq!(feed.status, StatusCode::OK, "{}", feed.body);
    let events = feed.body["results"].as_array().unwrap();
    assert!(
        events.iter().any(|e| e["op"] == "reset" && e["reason"] == "permissions_changed"),
        "expected reset event in feed: {events:?}"
    );
    let gm_photos_after = hub.call("GET", "/v1/photos", Some(&grandma_tok), &[], None).await;
    assert_eq!(gm_photos_after.body["results"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn media_variants_view_only_policy_range_streaming_and_head() {
    use image::codecs::jpeg::JpegEncoder;
    use image::{ColorType, Rgb, RgbImage};

    let (hub, admin) = TestHub::set_up().await;

    // Install photo app with blob_policy.original_capability = "save_photo".
    let manifest = json!({
        "display_name": "Family Photos",
        "permissions": [
            "albums:write",
            "photos:write",
            "blobs:write_referenced",
            "grants:manage",
            "invites:create_guest"
        ],
        "collections": [
            { "name": "albums", "fields": [{ "name": "title", "kind": "string", "required": true }] },
            { "name": "photos", "fields": [
                { "name": "album", "kind": "reference", "collection": "albums", "required": true },
                { "name": "blob", "kind": "reference", "collection": "blobs", "required": true }
            ]}
        ],
        "access": {
            "member_default": "none",
            "inheritance": [
                { "collection": "photos", "via_field": "album", "target": "albums" }
            ],
            "capabilities": [
                { "id": "save_photo", "display_name": "Save original photos", "default": false }
            ],
            "blob_policy": {
                "original_capability": "save_photo"
            },
            "roles": {
                "viewer": {
                    "display_name": "View only",
                    "records": { "albums": ["read"], "photos": ["read"] },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false }
                }
            }
        },
        "pages": { "entry": "index.html" }
    });
    install(
        &hub,
        &admin,
        bundle("family-photos", "1.0.0", manifest, &[("index.html", "<h1>Photos</h1>")]),
    )
    .await;

    // Build a 1000x500 JPEG with an EXIF APP1 block containing GPS text + Orientation=6.
    let mut rgb = RgbImage::new(1000, 500);
    for (x, y, px) in rgb.enumerate_pixels_mut() {
        *px = Rgb([(x % 256) as u8, (y % 256) as u8, 200]);
    }
    let mut raw_jpg = Vec::new();
    JpegEncoder::new_with_quality(&mut raw_jpg, 90)
        .encode(rgb.as_raw(), 1000, 500, ColorType::Rgb8.into())
        .unwrap();
    let secret = b"HOME_GPS_COORDS\0";
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&6u16.to_le_bytes());
    tiff.extend_from_slice(&0u16.to_le_bytes());
    tiff.extend_from_slice(&0x010Eu16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&(secret.len() as u32).to_le_bytes());
    tiff.extend_from_slice(&38u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(secret);
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&tiff);
    let mut jpg_with_exif = Vec::new();
    jpg_with_exif.extend_from_slice(&raw_jpg[..2]);
    jpg_with_exif.extend_from_slice(&[0xFF, 0xE1]);
    jpg_with_exif.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    jpg_with_exif.extend_from_slice(&app1);
    jpg_with_exif.extend_from_slice(&raw_jpg[2..]);

    // Stream upload image blob + create album & photo record.
    let up_req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "image/jpeg")
        .body(Body::from(jpg_with_exif.clone()))
        .unwrap();
    let up_res = raw(&hub, up_req).await;
    assert_eq!(up_res.status(), StatusCode::OK);
    let up_json: Value = serde_json::from_slice(&up_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let blob_path = up_json["path"].as_str().unwrap().to_string();

    let al = hub
        .call("POST", "/v1/albums?id=al-1", Some(&admin), &[], Some(json!({"title": "Trip"})))
        .await;
    assert_eq!(al.status, StatusCode::OK, "{}", al.body);
    let ph = hub
        .call("POST", "/v1/photos?id=ph-1", Some(&admin), &[], Some(json!({"album": "albums/al-1", "blob": blob_path})))
        .await;
    assert_eq!(ph.status, StatusCode::OK, "{}", ph.body);

    // Invite Grandma as viewer (save_photo defaults to false).
    let inv = hub
        .call(
            "POST",
            "/v1/apps/family-photos:inviteGuest",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Grandma",
                "grants": [{ "target": "albums/al-1", "role": "viewer" }]
            })),
        )
        .await;
    assert_eq!(inv.status, StatusCode::OK, "{}", inv.body);
    let claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{}:claimForApp", inv.body["invite"]["id"].as_str().unwrap()),
            None,
            &[],
            Some(json!({"secret": inv.body["secret"]})),
        )
        .await;
    assert_eq!(claim.status, StatusCode::OK, "{}", claim.body);
    let grandma_tok = claim.body["access_token"].as_str().unwrap().to_string();

    // 1. Grandma asking for ?variant=original is denied (403).
    let req = Request::builder()
        .uri(format!("/v1/{blob_path}:download?variant=original"))
        .header("authorization", format!("Bearer {grandma_tok}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::FORBIDDEN);

    // 2. Grandma calling bare :download gets EXIF-stripped `view` rendition (NOT raw EXIF bytes!).
    let req = Request::builder()
        .uri(format!("/v1/{blob_path}:download"))
        .header("authorization", format!("Bearer {grandma_tok}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers().get("x-homestead-variant").unwrap(), "view");
    assert_eq!(res.headers().get("cache-control").unwrap(), "private, no-cache");
    assert_eq!(res.headers().get("accept-ranges").unwrap(), "bytes");
    let view_etag = res.headers().get("etag").unwrap().to_str().unwrap().to_string();
    let view_bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert!(!view_bytes.windows(b"HOME_GPS_COORDS".len()).any(|w| w == b"HOME_GPS_COORDS"));
    let decoded_view = image::load_from_memory(&view_bytes).unwrap();
    // EXIF orientation=6 rotated 1000x500 -> 500x1000 portrait
    assert_eq!((decoded_view.width(), decoded_view.height()), (500, 1000));

    // 3. If-None-Match returns 304 Not Modified.
    let req = Request::builder()
        .uri(format!("/v1/{blob_path}:download"))
        .header("authorization", format!("Bearer {grandma_tok}"))
        .header("if-none-match", &view_etag)
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::NOT_MODIFIED);

    // 4. Thumb variant scales to max 400px (200x400) and supports HEAD + Range!
    let req = Request::builder()
        .uri(format!("/v1/{blob_path}:download?variant=thumb"))
        .header("authorization", format!("Bearer {grandma_tok}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers().get("x-homestead-variant").unwrap(), "thumb");
    let thumb_bytes = res.into_body().collect().await.unwrap().to_bytes();
    let decoded_thumb = image::load_from_memory(&thumb_bytes).unwrap();
    assert_eq!((decoded_thumb.width(), decoded_thumb.height()), (200, 400));

    // 5. Admin gets full original bytes with EXIF intact.
    let req = Request::builder()
        .uri(format!("/v1/{blob_path}:download?variant=original"))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers().get("x-homestead-variant").unwrap(), "original");
    let orig_bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(orig_bytes.as_ref(), jpg_with_exif.as_slice());

    // 6. HEAD + HTTP Range (206 Partial Content, suffix range, 416 Unsatisfiable).
    let payload: Vec<u8> = (0u8..=99).collect();
    let up_bin = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "video/mp4")
            .body(Body::from(payload.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(up_bin.status(), StatusCode::OK);
    let bin_json: Value = serde_json::from_slice(&up_bin.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let bin_path = bin_json["path"].as_str().unwrap().to_string();

    // HEAD probe
    let head_res = raw(
        &hub,
        Request::builder()
            .method("HEAD")
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(head_res.status(), StatusCode::OK);
    assert_eq!(head_res.headers().get("accept-ranges").unwrap(), "bytes");
    assert_eq!(head_res.headers().get("content-length").unwrap(), "100");
    assert!(head_res.into_body().collect().await.unwrap().to_bytes().is_empty());

    // Range: bytes=10-29 -> 20 bytes
    let r1 = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .header("range", "bytes=10-29")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(r1.headers().get("content-range").unwrap(), "bytes 10-29/100");
    assert_eq!(r1.headers().get("content-length").unwrap(), "20");
    assert_eq!(r1.into_body().collect().await.unwrap().to_bytes().as_ref(), &payload[10..30]);

    // Suffix range: bytes=-15 -> last 15 bytes
    let r2 = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .header("range", "bytes=-15")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(r2.headers().get("content-range").unwrap(), "bytes 85-99/100");
    assert_eq!(r2.into_body().collect().await.unwrap().to_bytes().as_ref(), &payload[85..100]);

    // Out of bounds range -> 416
    let r3 = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .header("range", "bytes=200-250")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r3.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(r3.headers().get("content-range").unwrap(), "bytes */100");
}

#[tokio::test]
async fn deduplicated_backup_repo_db_only_gc_verify_portable_download_and_restore_from_folder() {
    let (hub, admin) = TestHub::set_up().await;
    let rec = hub
        .call("POST", "/v1/homestead:createRecoveryKey", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(rec.status, StatusCode::OK, "{}", rec.body);
    let key = rec.body["recovery_key"].as_str().unwrap().to_string();

    let backup_dir = std::env::temp_dir().join(format!(
        "homestead-dedup-hub-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&backup_dir).unwrap();

    // Point backups at isolated directory and confirm default blob_mode is "deduplicated".
    let set = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({
                "folder": backup_dir.to_string_lossy(),
                "enabled": true,
                "keep": 2
            })),
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    assert_eq!(set.body["blob_mode"], "deduplicated");

    // Upload two blobs (1.2 MB and 200 KB).
    let pic1 = vec![0x42u8; 1200 * 1024];
    let pic2 = vec![0x77u8; 200 * 1024];
    let up1 = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "image/jpeg")
            .body(Body::from(pic1.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(up1.status(), StatusCode::OK);
    let b1: Value = serde_json::from_slice(&up1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let up2 = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "image/jpeg")
            .body(Body::from(pic2.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(up2.status(), StatusCode::OK);
    let b2: Value = serde_json::from_slice(&up2.into_body().collect().await.unwrap().to_bytes()).unwrap();

    // Backup 1: encrypts both blobs once.
    let bk1 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk1.status, StatusCode::OK, "{}", bk1.body);
    assert_eq!(bk1.body["format"], 2);
    assert_eq!(bk1.body["blob_mode"], "deduplicated");
    assert_eq!(bk1.body["new_blobs"], 2);
    assert_eq!(bk1.body["reused_blobs"], 0);
    assert!(bk1.body["snapshot_bytes"].as_u64().unwrap() < 900 * 1024);

    // Backup 2: reuses both blobs (0 new_blobs!).
    let bk2 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk2.status, StatusCode::OK, "{}", bk2.body);
    assert_eq!(bk2.body["new_blobs"], 0);
    assert_eq!(bk2.body["reused_blobs"], 2);
    let snap2_name = bk2.body["name"].as_str().unwrap().to_string();

    // GET /v1/backups includes repo stats.
    let listed = hub.call("GET", "/v1/backups", Some(&admin), &[], None).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.body["repo"]["blob_count"], 2);
    assert_eq!(listed.body["repo"]["snapshot_count"], 2);

    // Verify latest backup (both header-only and full with recovery key).
    let vh = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(vh.status, StatusCode::OK, "{}", vh.body);
    assert_eq!(vh.body["ok"], true);
    assert_eq!(vh.body["format"], 2);

    let vf = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": key})),
        )
        .await;
    assert_eq!(vf.status, StatusCode::OK, "{}", vf.body);
    assert_eq!(vf.body["ok"], true);
    assert_eq!(vf.body["decrypted_ok"], true);
    assert_eq!(vf.body["files"], 2);

    // Download mode=snapshot (tiny V2 file) vs default mode=portable (self-contained V1 stream).
    let raw_snap = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{snap2_name}:download?mode=snapshot"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(raw_snap.status(), StatusCode::OK);
    let snap_bytes = raw_snap.into_body().collect().await.unwrap().to_bytes();

    let port_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{snap2_name}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(port_res.status(), StatusCode::OK);
    let port_bytes = port_res.into_body().collect().await.unwrap().to_bytes();
    assert!(port_bytes.starts_with(b"HSBK1\n"));
    assert!(port_bytes.len() > snap_bytes.len() + 1000 * 1024);

    // Restore directly from backup folder into a fresh hub via POST /v1/homestead:restoreFromFolder!
    let fresh = TestHub::new();
    let rf = raw(
        &fresh,
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restoreFromFolder")
            .header("content-type", "application/json")
            .header("x-setup-code", SETUP_CODE)
            .header("x-recovery-key", &key)
            .body(Body::from(json!({"folder": backup_dir.to_string_lossy()}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(rf.status(), StatusCode::OK);
    let dl1 = raw(
        &fresh,
        Request::builder()
            .uri(format!("/v1/{}:download", b1["path"].as_str().unwrap()))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(dl1.status(), StatusCode::OK);
    assert_eq!(dl1.into_body().collect().await.unwrap().to_bytes().as_ref(), pic1.as_slice());

    // Delete blob 2, set keep=1, take backup 3 -> GC reclaims blob 2!
    let del = hub
        .call("DELETE", &format!("/v1/{}", b2["path"].as_str().unwrap()), Some(&admin), &[], None)
        .await;
    assert_eq!(del.status, StatusCode::OK, "{}", del.body);
    let k1 = hub
        .call("PATCH", "/v1/homestead/backup-settings", Some(&admin), &[], Some(json!({"keep": 1})))
        .await;
    assert_eq!(k1.status, StatusCode::OK, "{}", k1.body);
    let bk3 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk3.status, StatusCode::OK, "{}", bk3.body);
    assert_eq!(bk3.body["gc"]["aborted"], false);
    assert_eq!(bk3.body["gc"]["removed_blobs"], 1);
    assert_eq!(bk3.body["repo"]["blob_count"], 1);

    // Switch to db_only mode -> snapshot has 0 files and restores cleanly via :restore!
    let dbo = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"blob_mode": "db_only", "keep": 1})),
        )
        .await;
    assert_eq!(dbo.status, StatusCode::OK, "{}", dbo.body);
    assert_eq!(dbo.body["blob_mode"], "db_only");

    let bk4 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk4.status, StatusCode::OK, "{}", bk4.body);
    assert_eq!(bk4.body["blob_mode"], "db_only");
    assert_eq!(bk4.body["files"], 0);
    assert_eq!(bk4.body["repo"]["blob_count"], 0);
    let snap4_name = bk4.body["name"].as_str().unwrap().to_string();

    let db_only_bytes = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{snap4_name}:download?mode=snapshot"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .into_body()
    .collect()
    .await
    .unwrap()
    .to_bytes();

    let fresh_db = TestHub::new();
    let r_db = raw(
        &fresh_db,
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restore")
            .header("x-setup-code", SETUP_CODE)
            .header("x-recovery-key", &key)
            .body(Body::from(db_only_bytes))
            .unwrap(),
    )
    .await;
    assert_eq!(r_db.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(&backup_dir);
}

#[test]
fn the_built_in_sources_match_the_sources_folder() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sources");
    let mut on_disk = Vec::new();
    for src in std::fs::read_dir(&root).unwrap() {
        let src = src.unwrap();
        if !src.file_type().unwrap().is_dir() {
            continue;
        }
        let mut stack = vec![src.path()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    on_disk.push(
                        p.strip_prefix(&root)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
        }
    }
    on_disk.sort();
    let mut built_in: Vec<String> = homestead_core::examples::BUILTIN_SOURCES
        .iter()
        .map(|(s, p, _)| format!("{s}/{p}"))
        .collect();
    built_in.sort();
    assert_eq!(
        built_in, on_disk,
        "keep crates/core/src/examples.rs BUILTIN_SOURCES in sync with sources/"
    );
}

#[tokio::test]
async fn folder_watcher_pipeline_sync_fts5_idempotency_and_undo() {
    let (hub, admin) = TestHub::set_up().await;

    // Install flagship Documents app and folder-watcher built-in source.
    let inst_app = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(example("documents")))
        .await;
    assert_eq!(inst_app.status, StatusCode::OK, "{}", inst_app.body);

    let inst_src = hub
        .call(
            "POST",
            "/v1/sources:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "folder-watcher"})),
        )
        .await;
    assert_eq!(inst_src.status, StatusCode::OK, "{}", inst_src.body);

    // Prepare a real watched folder containing a text document.
    let watch_dir = std::env::temp_dir().join(format!(
        "homestead-watch-test-{}",
        homestead_core::ids::random(8)
    ));
    std::fs::create_dir_all(&watch_dir).unwrap();
    std::fs::write(
        watch_dir.join("2026-property-tax-notice.txt"),
        "County Assessor Property Tax Bill 2026\nParcel #99812\nTotal Due: $4,210.00\n",
    )
    .unwrap();

    // Create pipeline connecting folder-watcher -> documents:intake.
    let pl = hub
        .call(
            "POST",
            "/v1/pipelines",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Tax Scans Folder",
                "source_id": "folder-watcher",
                "target_app_id": "documents",
                "intake_handler_id": "intake",
                "folder_path": watch_dir.to_string_lossy(),
                "config": { "mode": "copy" },
                "defaults": { "tags": ["watched-folder"] },
                "enabled": true
            })),
        )
        .await;
    assert_eq!(pl.status, StatusCode::OK, "{}", pl.body);
    let pl_id = pl.body["id"].as_str().unwrap().to_string();

    // Dry-run preview must emit 1 item and write 0 documents.
    let preview = hub
        .call("POST", &format!("/v1/pipelines/{pl_id}:preview"), Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    assert_eq!(preview.body["items"].as_array().unwrap().len(), 1, "{}", preview.body);
    let docs_before = hub.call("GET", "/v1/documents", Some(&admin), &[], None).await;
    assert_eq!(docs_before.body["results"].as_array().unwrap().len(), 0);

    // Real sync ingests the file and indexes extracted_text in FTS5.
    let sync1 = hub
        .call("POST", &format!("/v1/pipelines/{pl_id}:sync"), Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(sync1.status, StatusCode::OK, "{}", sync1.body);
    assert_eq!(sync1.body["state"], "succeeded", "{}", sync1.body);
    assert_eq!(sync1.body["imported_count"], 1, "{}", sync1.body);
    let run1_id = sync1.body["id"].as_str().unwrap().to_string();

    // Full-text search finds the document by text inside the file.
    let fts = hub
        .call("GET", "/v1/documents?search=Parcel%2099812", Some(&admin), &[], None)
        .await;
    assert_eq!(fts.status, StatusCode::OK, "{}", fts.body);
    let fts_results = fts.body["results"].as_array().unwrap();
    assert_eq!(fts_results.len(), 1, "{}", fts.body);
    assert_eq!(fts_results[0]["source_label"], "Tax Scans Folder");

    // Second sync is idempotent (0 new duplicates created).
    let sync2 = hub
        .call("POST", &format!("/v1/pipelines/{pl_id}:sync"), Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(sync2.status, StatusCode::OK, "{}", sync2.body);
    assert_eq!(sync2.body["imported_count"], 0, "{}", sync2.body);
    assert_eq!(sync2.body["skipped_count"], 1, "{}", sync2.body);

    // 1-click Undo soft-deletes all records created by run1.
    let undo = hub
        .call(
            "POST",
            &format!("/v1/pipelines/{pl_id}/runs/{run1_id}:undo"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(undo.status, StatusCode::OK, "{}", undo.body);
    assert_eq!(undo.body["deleted"], 1, "{}", undo.body);

    let docs_after_undo = hub.call("GET", "/v1/documents", Some(&admin), &[], None).await;
    assert_eq!(docs_after_undo.body["results"].as_array().unwrap().len(), 0);

    let _ = std::fs::remove_dir_all(&watch_dir);
}

#[tokio::test]
async fn quick_drop_webhook_drop_key_is_write_only() {
    let (hub, admin) = TestHub::set_up().await;

    let inst_app = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(example("documents")))
        .await;
    assert_eq!(inst_app.status, StatusCode::OK, "{}", inst_app.body);

    let inst_src = hub
        .call(
            "POST",
            "/v1/sources:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "quick-drop"})),
        )
        .await;
    assert_eq!(inst_src.status, StatusCode::OK, "{}", inst_src.body);

    let pl = hub
        .call(
            "POST",
            "/v1/pipelines",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "iOS Shortcut Drop",
                "source_id": "quick-drop",
                "target_app_id": "documents",
                "intake_handler_id": "intake",
                "enabled": true
            })),
        )
        .await;
    assert_eq!(pl.status, StatusCode::OK, "{}", pl.body);
    let pl_id = pl.body["id"].as_str().unwrap().to_string();

    // Rotate a Drop Key for the webhook pipeline.
    let rot = hub
        .call(
            "POST",
            &format!("/v1/pipelines/{pl_id}:rotateDropKey"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(rot.status, StatusCode::OK, "{}", rot.body);
    let drop_key = rot.body["drop_key"].as_str().unwrap().to_string();
    assert!(drop_key.starts_with("hsd_"), "unexpected drop key format: {drop_key}");

    // Security invariant: Drop Key is strictly write-only and rejected on all read endpoints.
    for path in ["/v1/people", "/v1/documents", "/v1/blobs", "/v1/pipelines"] {
        let denied = hub.call("GET", path, Some(&drop_key), &[], None).await;
        assert_eq!(
            denied.status,
            StatusCode::UNAUTHORIZED,
            "drop key must not read {path}: {}",
            denied.body
        );
    }

    // Wrong Drop Key is rejected on webhook endpoint.
    let bad = hub
        .call(
            "POST",
            &format!("/v1/ingest/{pl_id}"),
            Some("hsd_wrong_token"),
            &[],
            Some(json!({"title": "Nope", "text": "Nope"})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);

    // Valid Drop Key ingests JSON text note into Documents.
    let ok = hub
        .call(
            "POST",
            &format!("/v1/ingest/{pl_id}"),
            Some(&drop_key),
            &[],
            Some(json!({
                "title": "Plumber Invoice",
                "filename": "plumber-invoice.txt",
                "text": "Acme Plumbing - Repaired kitchen sink - $275.00",
                "tags": ["home-repair"]
            })),
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
    assert_eq!(ok.body["imported"], 1, "{}", ok.body);

    let docs = hub
        .call("GET", "/v1/documents?search=Plumbing", Some(&admin), &[], None)
        .await;
    assert_eq!(docs.status, StatusCode::OK, "{}", docs.body);
    assert_eq!(docs.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(docs.body["results"][0]["title"], "Plumber Invoice");
}

#[tokio::test]
async fn mcp_source_lifecycle_sandbox_test_and_propose() {
    let (hub, admin) = TestHub::set_up().await;

    // Install Documents app on live hub so deliver_to_app can target it in sandbox too.
    let inst_app = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(example("documents")))
        .await;
    assert_eq!(inst_app.status, StatusCode::OK, "{}", inst_app.body);

    // Create builder agent token.
    let app = hub
        .call(
            "POST",
            "/v1/apps?id=src-builder",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Source Builder",
                "scopes": ["schema:read", "sandboxes:write", "proposals:write"]
            })),
        )
        .await;
    assert_eq!(app.status, StatusCode::OK, "{}", app.body);
    let agent = hub
        .call("POST", "/v1/apps/src-builder:issueToken", Some(&admin), &[], None)
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. get_example supports built-in sources (`source:gmail`).
    let (err, ex) = tool(&hub, &agent, "get_example", json!({"name": "source:gmail"})).await;
    assert!(!err, "{ex}");
    assert!(ex["files"]["manifest.json"].is_string(), "{ex}");

    // 2. validate_source validates a custom one-way source bundle.
    let custom_files = json!({
        "manifest.json": serde_json::to_string(&json!({
            "manifest_version": 1,
            "kind": "source",
            "id": "mock-statements",
            "display_name": "Mock Statements",
            "version": "1.0.0",
            "description": "Pulls monthly PDF statements from a mock bank API.",
            "emits": ["file"],
            "triggers": [{ "kind": "schedule", "cron": "0 * * * *", "handler": "handlers/sync.js" }],
            "capabilities": {
                "network": { "allow": ["api.mockbank.example"] }
            }
        })).unwrap(),
        "handlers/sync.js": r#"
function run(event) {
    const res = homestead.net.fetch("https://api.mockbank.example/statements");
    const list = res.json();
    for (const s of list.items) {
        const blob = homestead.blobs.putText("text/plain", s.body, s.filename);
        homestead.ingest.emit({
            external_id: s.id,
            kind: "file",
            title: s.title,
            blobs: [{ blob: blob.blob, mime_type: "text/plain", file_name: s.filename, role: "primary" }],
            hints: { tags: ["bank-statement"] }
        });
    }
    return { count: list.items.length };
}
"#
    });
    let (err, val) = tool(&hub, &agent, "validate_source", json!({"files": custom_files})).await;
    assert!(!err, "{val}");
    assert_eq!(val["id"], "mock-statements", "{val}");

    // 3. Create sandbox (inherits installed Documents app), install source, run offline sandbox_test_source with mock_http + deliver_to_app.
    let (err, sb) = tool(&hub, &agent, "create_sandbox", json!({})).await;
    assert!(!err, "{sb}");
    let sb_id = sb["id"].as_str().unwrap().to_string();

    let (err, sb_src) = tool(
        &hub,
        &agent,
        "sandbox_install_source",
        json!({"sandbox": sb_id, "files": custom_files}),
    )
    .await;
    assert!(!err, "{sb_src}");

    let (err, test_res) = tool(
        &hub,
        &agent,
        "sandbox_test_source",
        json!({
            "sandbox": sb_id,
            "source": "mock-statements",
            "mock_http": [
                {
                    "match_url": "https://api.mockbank.example/statements",
                    "status": 200,
                    "body_text": "{\"items\":[{\"id\":\"stmt-jan\",\"title\":\"January Statement\",\"filename\":\"jan.txt\",\"body\":\"Ending balance $1234.56\"}]}"
                }
            ],
            "deliver_to_app": {
                "app_id": "documents",
                "intake_handler_id": "intake"
            }
        }),
    )
    .await;
    assert!(!err, "{test_res}");
    assert_eq!(test_res["emitted_items"].as_array().unwrap().len(), 1, "{test_res}");
    assert_eq!(test_res["delivery"]["imported_count"], 1, "{test_res}");

    // 4. Propose installing the source on the live Homestead, then admin approves and reverts.
    let (err, prop) = tool(
        &hub,
        &agent,
        "propose_source",
        json!({
            "title": "Install Mock Statements Source",
            "rationale": "Sync monthly statements into Documents.",
            "files": custom_files
        }),
    )
    .await;
    assert!(!err, "{prop}");
    let prop_id = prop["id"].as_str().unwrap().to_string();

    let approved = hub
        .call(
            "POST",
            &format!("/v1/proposals/{prop_id}:approve"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);

    let (err, listed) = tool(&hub, &agent, "list_sources", json!({})).await;
    assert!(!err, "{listed}");
    assert!(
        listed["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "mock-statements"),
        "{listed}"
    );

    let reverted = hub
        .call(
            "POST",
            &format!("/v1/proposals/{prop_id}:revert"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(reverted.status, StatusCode::OK, "{}", reverted.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn blobs_pdf_merge_split_export_zip_and_hybrid_semantic_search() {
    use axum::{routing::post as axum_post, Json as AxumJson, Router};

    let (hub, admin) = TestHub::set_up().await;

    let inst_app = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(example("documents")))
        .await;
    assert_eq!(inst_app.status, StatusCode::OK, "{}", inst_app.body);

    // 1. Upload two text blobs, merge them into a 2-page PDF, split back into 2 single-page PDFs, and export a ZIP archive.
    let upload_txt = |name: &'static str, body: &'static str| {
        Request::builder()
            .method("POST")
            .uri(format!("/v1/blobs?filename={name}"))
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "text/plain")
            .body(Body::from(body))
            .unwrap()
    };
    let r1 = raw(&hub, upload_txt("page1.txt", "First page of claim")).await;
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: Value = serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let b1_path = b1["path"].as_str().unwrap().to_string();

    let r2 = raw(&hub, upload_txt("page2.txt", "Second page of claim")).await;
    assert_eq!(r2.status(), StatusCode::OK);
    let b2: Value = serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let b2_path = b2["path"].as_str().unwrap().to_string();

    let merged = hub
        .call(
            "POST",
            "/v1/blobs:mergeToPdf",
            Some(&admin),
            &[],
            Some(json!({"blobs": [b1_path, b2_path]})),
        )
        .await;
    assert_eq!(merged.status, StatusCode::OK, "{}", merged.body);
    let merged_path = merged.body["path"].as_str().unwrap().to_string();
    assert_eq!(merged.body["content_type"], "application/pdf");

    let split = hub
        .call(
            "POST",
            "/v1/blobs:splitPdf",
            Some(&admin),
            &[],
            Some(json!({"blob": merged_path, "ranges": [[1, 1], [2, 2]]})),
        )
        .await;
    assert_eq!(split.status, StatusCode::OK, "{}", split.body);
    assert_eq!(split.body["blobs"].as_array().unwrap().len(), 2, "{}", split.body);

    // Export clean ZIP archive and check PKZIP signature + entry filenames.
    let zip_req = Request::builder()
        .method("POST")
        .uri("/v1/blobs:exportZip")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "archive_name": "2026-docs.zip",
                "entries": [
                    { "path_in_zip": "2026/other/page1.txt", "blob": b1_path },
                    { "path_in_zip": "index.csv", "text_content": "path,title\n2026/other/page1.txt,Page 1\n" },
                    { "path_in_zip": "index.json", "text_content": "[{\"title\":\"Page 1\"}]\n" }
                ]
            }))
            .unwrap(),
        ))
        .unwrap();
    let zip_res = raw(&hub, zip_req).await;
    assert_eq!(zip_res.status(), StatusCode::OK);
    assert_eq!(zip_res.headers()["content-type"], "application/zip");
    let zip_bytes = zip_res.into_body().collect().await.unwrap().to_bytes();
    assert!(zip_bytes.starts_with(b"PK\x03\x04"), "expected PKZIP local file header");
    let zip_str = String::from_utf8_lossy(&zip_bytes);
    assert!(zip_str.contains("2026/other/page1.txt"));
    assert!(zip_str.contains("index.csv"));
    assert!(zip_str.contains("index.json"));

    // 2. Hybrid semantic search against a local mock OpenAI-compatible /v1/embeddings server.
    let embed_app = Router::new().route(
        "/v1/embeddings",
        axum_post(|AxumJson(payload): AxumJson<Value>| async move {
            let input = payload["input"].as_str().unwrap_or("").to_lowercase();
            // Map "car"/"auto"/"vehicle" to axis 0, "roof"/"home"/"house" to axis 1.
            let v0 = if input.contains("car") || input.contains("auto") || input.contains("geico") {
                1.0_f32
            } else {
                0.0_f32
            };
            let v1 = if input.contains("roof") || input.contains("home") || input.contains("house") {
                1.0_f32
            } else {
                0.0_f32
            };
            AxumJson(json!({
                "data": [{ "embedding": [v0, v1, 0.01] }]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let embed_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, embed_app).await.unwrap();
    });

    // Enable local embed tier pointing at the mock server.
    let ai_cfg = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": {
                    "kind": "openai_compat",
                    "base_url": format!("http://127.0.0.1:{}", embed_addr.port())
                },
                "tiers": {
                    "embed": { "provider": "local", "model": "mock-embed" }
                }
            })),
        )
        .await;
    assert_eq!(ai_cfg.status, StatusCode::OK, "{}", ai_cfg.body);

    // Create two documents where "car" never literally appears in the auto policy text.
    let d_auto = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Geico Policy Declarations",
                "file": b1_path,
                "doc_type": "insurance",
                "extracted_text": "Auto coverage summary for sedan."
            })),
        )
        .await;
    assert_eq!(d_auto.status, StatusCode::OK, "{}", d_auto.body);

    let d_home = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Roofing Warranty",
                "file": b2_path,
                "doc_type": "warranty",
                "extracted_text": "25-year architectural shingle roof warranty."
            })),
        )
        .await;
    assert_eq!(d_home.status, StatusCode::OK, "{}", d_home.body);

    // Querying "car" has 0 FTS keyword matches, so hybrid search finds Geico via semantic vector!
    let sem = hub
        .call(
            "GET",
            "/v1/documents?search=car&search_mode=auto",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(sem.status, StatusCode::OK, "{}", sem.body);
    let results = sem.body["results"].as_array().unwrap();
    assert!(!results.is_empty(), "expected semantic match for 'car': {}", sem.body);
    assert_eq!(results[0]["title"], "Geico Policy Declarations");
}

#[tokio::test]
async fn documents_v2_rules_radar_checklist_cases_and_guest_packet_isolation() {
    let (hub, admin) = TestHub::set_up().await;

    let inst_app = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(example("documents")))
        .await;
    assert_eq!(inst_app.status, StatusCode::OK, "{}", inst_app.body);

    let up = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs?filename=vanguard-1099.txt")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "text/plain")
            .body(Body::from("Vanguard Form 1099-DIV Tax Year 2025"))
            .unwrap(),
    )
    .await;
    assert_eq!(up.status(), StatusCode::OK);
    let blob_path = serde_json::from_slice::<Value>(&up.into_body().collect().await.unwrap().to_bytes())
        .unwrap()["path"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Seed a prior-year tax form and run radar:seed_expected_year for 2026.
    let tax25 = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "2025 1099-DIV Vanguard",
                "file": blob_path,
                "doc_type": "tax-form",
                "merchant_or_org": "Vanguard",
                "tax_year": 2025,
                "document_date": "2026-02-10T12:00:00Z",
                "parse_status": "parsed"
            })),
        )
        .await;
    assert_eq!(tax25.status, StatusCode::OK, "{}", tax25.body);
    let doc_path = tax25.body["path"].as_str().unwrap().to_string();

    let seeded = hub
        .call(
            "POST",
            "/v1/apps/documents:runHandler",
            Some(&admin),
            &[],
            Some(json!({
                "handler": "radar",
                "input": { "action": "seed_expected_year", "year": 2026 }
            })),
        )
        .await;
    assert_eq!(seeded.status, StatusCode::OK, "{}", seeded.body);
    assert_eq!(seeded.body["status"], "succeeded", "{}", seeded.body);
    assert_eq!(seeded.body["result"]["created"], 1, "{}", seeded.body);

    let expected = hub
        .call("GET", "/v1/expected_documents", Some(&admin), &[], None)
        .await;
    assert_eq!(expected.status, StatusCode::OK, "{}", expected.body);
    assert_eq!(expected.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(expected.body["results"][0]["year"], 2026);
    assert_eq!(expected.body["results"][0]["status"], "waiting");

    // 2. Create a case and link the document via suggest-links handler.
    let case_res = hub
        .call(
            "POST",
            "/v1/document_cases",
            Some(&admin),
            &[],
            Some(json!({
                "title": "2025 Tax Filing",
                "status": "open",
                "category": "Tax"
            })),
        )
        .await;
    assert_eq!(case_res.status, StatusCode::OK, "{}", case_res.body);
    let case_path = case_res.body["path"].as_str().unwrap().to_string();

    let link_run = hub
        .call(
            "POST",
            "/v1/apps/documents:runHandler",
            Some(&admin),
            &[],
            Some(json!({
                "handler": "suggest-links",
                "input": {
                    "action": "link_case",
                    "document_path": doc_path,
                    "case_path": case_path
                }
            })),
        )
        .await;
    assert_eq!(link_run.status, StatusCode::OK, "{}", link_run.body);
    assert_eq!(link_run.body["status"], "succeeded", "{}", link_run.body);

    // 3. Publish a Guest Packet surface from the Documents app page and verify guest isolation.
    let cpa_token = hub.person(&admin, "cpa", "guest").await;
    let docs_page = page_token(&hub, "documents", &admin).await;
    let pub_res = hub
        .call(
            "POST",
            "/v1/apps/documents:publishSurface",
            Some(&docs_page),
            &[],
            Some(json!({
                "surface": "packet",
                "people": ["people/cpa"],
                "files": [blob_path],
                "data": {
                    "title": "CPA Tax Packet",
                    "documents": [{
                        "title": "2025 1099-DIV Vanguard",
                        "doc_type": "tax-form",
                        "file": blob_path,
                        "file_name": "vanguard-1099.txt"
                    }]
                }
            })),
        )
        .await;
    assert_eq!(pub_res.status, StatusCode::OK, "{}", pub_res.body);
    assert!(pub_res.body["open_link"].is_string(), "{}", pub_res.body);
    // Guest cannot list the household documents collection directly.
    let guest_list = hub
        .call("GET", "/v1/documents", Some(&cpa_token), &[], None)
        .await;
    assert_eq!(guest_list.status, StatusCode::FORBIDDEN, "{}", guest_list.body);
}

#[tokio::test]
async fn gmail_builtin_source_sync_multi_attachment_and_history_state() {
    use base64::Engine;

    let (hub, admin) = TestHub::set_up().await;

    // Create builder agent token to run sandbox_test_source against built-in gmail source.
    let app = hub
        .call(
            "POST",
            "/v1/apps?id=gmail-tester",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Gmail Tester",
                "scopes": ["schema:read", "sandboxes:write", "proposals:write"]
            })),
        )
        .await;
    assert_eq!(app.status, StatusCode::OK, "{}", app.body);
    let agent = hub
        .call("POST", "/v1/apps/gmail-tester:issueToken", Some(&admin), &[], None)
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    let (err, sb) = tool(&hub, &agent, "create_sandbox", json!({})).await;
    assert!(!err, "{sb}");
    let sb_id = sb["id"].as_str().unwrap().to_string();

    let (err, docs_ex) = tool(&hub, &agent, "get_example", json!({"name": "documents"})).await;
    assert!(!err, "{docs_ex}");
    let (err, sb_app) = tool(
        &hub,
        &agent,
        "sandbox_install",
        json!({"sandbox": sb_id, "files": docs_ex["files"]}),
    )
    .await;
    assert!(!err, "{sb_app}");

    // Fetch built-in gmail source bundle via get_example and install in sandbox.
    let (err, gmail_ex) = tool(&hub, &agent, "get_example", json!({"name": "source:gmail"})).await;
    assert!(!err, "{gmail_ex}");
    let (err, sb_src) = tool(
        &hub,
        &agent,
        "sandbox_install_source",
        json!({"sandbox": sb_id, "files": gmail_ex["files"]}),
    )
    .await;
    assert!(!err, "{sb_src}");

    let body_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode("Hi Alex, attached is your 2026 dental statement from Smile Dental for $185.00.");
    let att_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode("Smile Dental Invoice #4421 Amount Due $185.00");

    let (err, test_res) = tool(
        &hub,
        &agent,
        "sandbox_test_source",
        json!({
            "sandbox": sb_id,
            "source": "gmail",
            "config": { "query": "label:homestead-docs", "max_messages": 10 },
            "mock_http": [
                {
                    "match_url": "https://gmail.googleapis.com/gmail/v1/users/me/labels",
                    "status": 200,
                    "body_text": serde_json::to_string(&json!({
                        "labels": [{ "id": "Label_1", "name": "homestead-docs" }]
                    })).unwrap()
                },
                {
                    "match_url": "https://gmail.googleapis.com/gmail/v1/users/me/messages/msg_101/attachments/att_pdf_1",
                    "status": 200,
                    "body_text": serde_json::to_string(&json!({ "data": att_b64 })).unwrap()
                },
                {
                    "match_url": "https://gmail.googleapis.com/gmail/v1/users/me/messages/msg_101",
                    "status": 200,
                    "body_text": serde_json::to_string(&json!({
                        "id": "msg_101",
                        "threadId": "thr_99",
                        "historyId": "900123",
                        "internalDate": "1775000000000",
                        "snippet": "Attached is your 2026 dental statement",
                        "payload": {
                            "headers": [
                                { "name": "Subject", "value": "Smile Dental Statement 2026" },
                                { "name": "From", "value": "billing@smiledental.example" },
                                { "name": "Date", "value": "Wed, 01 Apr 2026 12:00:00 +0000" }
                            ],
                            "parts": [
                                {
                                    "mimeType": "text/plain",
                                    "body": { "data": body_b64 }
                                },
                                {
                                    "filename": "dental-invoice-4421.txt",
                                    "mimeType": "text/plain",
                                    "body": { "attachmentId": "att_pdf_1" }
                                }
                            ]
                        }
                    })).unwrap()
                },
                {
                    "match_url": "https://gmail.googleapis.com/gmail/v1/users/me/messages",
                    "status": 200,
                    "body_text": serde_json::to_string(&json!({
                        "messages": [{ "id": "msg_101", "threadId": "thr_99" }]
                    })).unwrap()
                }
            ],
            "deliver_to_app": {
                "app_id": "documents",
                "intake_handler_id": "intake"
            }
        }),
    )
    .await;
    assert!(!err, "{test_res}");
    assert_eq!(test_res["emitted_items"].as_array().unwrap().len(), 1, "{test_res}");
    assert_eq!(test_res["emitted_items"][0]["kind"], "email", "{test_res}");
    // Should contain both the decoded email body text and the extracted attachment blob.
    assert!(
        test_res["emitted_items"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("Smile Dental"),
        "{test_res}"
    );
    assert_eq!(
        test_res["emitted_items"][0]["blobs"].as_array().unwrap().len(),
        1,
        "{test_res}"
    );
    assert_eq!(
        test_res["emitted_items"][0]["blobs"][0]["file_name"],
        "dental-invoice-4421.txt",
        "{test_res}"
    );
    assert_eq!(test_res["next_state"]["history_id"], "900123", "{test_res}");
    assert_eq!(test_res["delivery"]["imported_count"], 1, "{test_res}");
}


