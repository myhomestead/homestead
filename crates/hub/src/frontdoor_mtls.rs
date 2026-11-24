//! Optional mutual TLS (mTLS) for the relay front door.
//!
//! When enabled (`front_door_mtls = "required"`), visitors connecting through
//! the relay front door must present a non-revoked client certificate signed by
//! this Homestead's dedicated Client-Auth CA.
//!
//! Enrollment is strictly home-network-only (`POST /v1/sessions/current:issueClientCert`):
//! - **Native apps (`homestead-client`) / CLI / MCP:** generate a keypair on
//!   device, send a CSR, and receive a signed leaf cert automatically once
//!   signed in locally with household approval and non-guest role.
//! - **Web browsers / PWAs:** download a password-protected `.p12` bundle or
//!   Apple `.mobileconfig` profile with one click from the console on Home Wi-Fi.
//!
//! Revocation is immediate: [`HomesteadClientCertVerifier`] checks the leaf
//! cert's SHA-256 fingerprint against SQLite `client_certs` on every handshake,
//! and revoking an OAuth connection, deleting an app, or calling
//! `:revokeAllAccess` automatically revokes all associated client certs.

use std::sync::{Arc, Weak};

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use base64::Engine;
use homestead_core::auth::{ClientCert, Principal, Role};
use homestead_core::{ids, timefmt, Error, Result};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose,
};
use rustls::client::danger::HandshakeSignatureValid;
use rustls::pki_types::{CertificateDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::WebPkiClientVerifier;
use rustls::{DigitallySignedStruct, DistinguishedName, RootCertStore, SignatureScheme};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::{raw_token, Auth};
use crate::frontdoor::{load_secret, save_secret};
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

pub const SETTING_MTLS: &str = "front_door_mtls";
const SECRET_CA_KEY: &str = "mtls_ca_key_pem";
const SECRET_CA_CERT: &str = "mtls_ca_cert_pem";

/// Default lifetime for issued device/browser client certificates (90 days).
pub const CLIENT_CERT_LIFETIME_DAYS: i64 = 90;

/// Verified mTLS client certificate attached to a front-door request.
#[derive(Debug, Clone)]
pub struct FrontDoorClientCert {
    pub id: String,
    pub person: String,
    pub app_id: Option<String>,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MtlsMode {
    Off,
    Required,
}

impl MtlsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Required => "required",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "off" => Ok(Self::Off),
            "required" => Ok(Self::Required),
            other => Err(Error::invalid(format!(
                "mtls must be \"off\" or \"required\" (got \"{other}\")"
            ))),
        }
    }

    pub fn load(hub: &Hub) -> Self {
        hub.store
            .setting(SETTING_MTLS)
            .ok()
            .flatten()
            .and_then(|s| Self::parse(&s).ok())
            .unwrap_or(Self::Off)
    }
}

/// Lowercase 64-char SHA-256 hex digest of a DER-encoded X.509 certificate.
pub fn cert_fingerprint_hex(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Ensures this Homestead has a persistent dedicated Client-Auth CA stored in
/// the `0o600` front-door sidecar (never in SQLite backups). Returns
/// `(ca_cert_pem, ca_key_pem, ca_cert_der)`.
pub fn ensure_client_ca(hub: &Hub) -> Result<(String, String, Vec<u8>)> {
    if let (Some(cert_pem), Some(key_pem)) = (
        load_secret(hub, SECRET_CA_CERT)?,
        load_secret(hub, SECRET_CA_KEY)?,
    ) {
        if let Ok(der) = pem_to_first_der(&cert_pem) {
            return Ok((cert_pem, key_pem, der));
        }
    }

    let homestead_name = hub
        .store
        .setting("homestead_name")?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Homestead".to_string());

    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    ca_params
        .distinguished_name
        .push(DnType::OrganizationName, "Homestead");
    ca_params.distinguished_name.push(
        DnType::CommonName,
        format!("Homestead Front Door Client CA ({homestead_name})"),
    );
    let now = time::OffsetDateTime::now_utc();
    ca_params.not_before = now - time::Duration::minutes(5);
    ca_params.not_after = now + time::Duration::days(3650);

    let ca_key = KeyPair::generate().map_err(|e| Error::Internal(format!("CA keygen: {e}")))?;
    let ca_cert = ca_params
        .self_signed(&ca_key)
        .map_err(|e| Error::Internal(format!("CA self-sign: {e}")))?;
    let cert_pem = ca_cert.pem();
    let key_pem = ca_key.serialize_pem();
    let cert_der = ca_cert.der().to_vec();

    save_secret(hub, SECRET_CA_CERT, &cert_pem)?;
    save_secret(hub, SECRET_CA_KEY, &key_pem)?;
    Ok((cert_pem, key_pem, cert_der))
}

fn pem_to_first_der(pem_str: &str) -> Result<Vec<u8>> {
    use rustls::pki_types::pem::PemObject;
    let der = CertificateDer::from_pem_slice(pem_str.as_bytes())
        .map_err(|e| Error::Internal(format!("invalid CA certificate PEM: {e}")))?;
    Ok(der.as_ref().to_vec())
}

fn load_ca_issuer(hub: &Hub) -> Result<(Issuer<'static, KeyPair>, String, Vec<u8>)> {
    let (ca_cert_pem, ca_key_pem, ca_der) = ensure_client_ca(hub)?;
    let ca_key = KeyPair::from_pem(&ca_key_pem)
        .map_err(|e| Error::Internal(format!("invalid CA key PEM: {e}")))?;
    let issuer = Issuer::from_ca_cert_pem(&ca_cert_pem, ca_key)
        .map_err(|e| Error::Internal(format!("invalid CA issuer: {e}")))?;
    Ok((issuer, ca_cert_pem, ca_der))
}

fn apply_leaf_constraints(params: &mut CertificateParams, label: &str, person: &str) -> String {
    params.is_ca = IsCa::NoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    params.subject_alt_names.clear();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(DnType::OrganizationName, "Homestead");
    dn.push(DnType::CommonName, format!("{label} ({person})"));
    params.distinguished_name = dn;
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::minutes(5);
    params.not_after = now + time::Duration::days(CLIENT_CERT_LIFETIME_DAYS);
    timefmt::after(CLIENT_CERT_LIFETIME_DAYS * 24 * 3600)
}

/// Signs a client-supplied PEM CSR (private key stays on device) and records
/// the issued cert in SQLite.
pub fn issue_from_csr(
    hub: &Hub,
    csr_pem: &str,
    person: &str,
    app_id: Option<&str>,
    connection_id: Option<&str>,
    label: &str,
    kind: &str,
) -> Result<(ClientCert, String, String)> {
    let mut csr = CertificateSigningRequestParams::from_pem(csr_pem)
        .map_err(|e| Error::invalid(format!("invalid CSR PEM: {e}")))?;
    let expire_time = apply_leaf_constraints(&mut csr.params, label, person);
    let (issuer, ca_cert_pem, _ca_der) = load_ca_issuer(hub)?;
    let leaf = csr
        .signed_by(&issuer)
        .map_err(|e| Error::Internal(format!("failed to sign CSR: {e}")))?;
    let fp = cert_fingerprint_hex(leaf.der().as_ref());
    let record = hub.store.create_client_cert(
        person,
        app_id,
        connection_id,
        label,
        kind,
        &fp,
        &expire_time,
    )?;
    Ok((record, leaf.pem(), ca_cert_pem))
}

/// Generates a fresh client keypair + signed leaf cert on the hub and packages
/// it as a password-protected PKCS#12 (`.p12`) or Apple `.mobileconfig` profile
/// for one-click browser installation.
pub struct BrowserBundle {
    pub record: ClientCert,
    pub format: String,
    pub filename: String,
    pub content_type: String,
    pub passphrase: String,
    pub bundle_bytes: Vec<u8>,
    pub ca_cert_pem: String,
}

pub fn issue_browser_bundle(
    hub: &Hub,
    person: &str,
    label: &str,
    format: &str,
) -> Result<BrowserBundle> {
    let format = match format.trim().to_ascii_lowercase().as_str() {
        "" | "p12" | "pkcs12" => "p12",
        "mobileconfig" | "apple" => "mobileconfig",
        other => {
            return Err(Error::invalid(format!(
                "format must be \"p12\" or \"mobileconfig\" (got \"{other}\")"
            )));
        }
    };

    let mut leaf_params = CertificateParams::default();
    let expire_time = apply_leaf_constraints(&mut leaf_params, label, person);
    let leaf_key =
        KeyPair::generate().map_err(|e| Error::Internal(format!("client keygen: {e}")))?;
    let (issuer, ca_cert_pem, ca_der) = load_ca_issuer(hub)?;
    let leaf = leaf_params
        .signed_by(&leaf_key, &issuer)
        .map_err(|e| Error::Internal(format!("failed to sign client cert: {e}")))?;

    let leaf_der = leaf.der().to_vec();
    let fp = cert_fingerprint_hex(&leaf_der);
    let record = hub.store.create_client_cert(
        person,
        None,
        None,
        label,
        "browser",
        &fp,
        &expire_time,
    )?;

    let passphrase = ids::random(16);
    let p12_bytes = build_pkcs12(&leaf_key.serialize_der(), &leaf_der, &ca_der, label, &passphrase)?;

    let homestead_name = hub
        .store
        .setting("homestead_name")?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Homestead".to_string());
    let slug = slugify(&homestead_name);

    let (filename, content_type, bundle_bytes) = if format == "mobileconfig" {
        let xml = build_mobileconfig(&homestead_name, label, &p12_bytes, &passphrase, &record.id);
        (
            format!("{slug}-front-door.mobileconfig"),
            "application/x-apple-aspen-config".to_string(),
            xml.into_bytes(),
        )
    } else {
        (
            format!("{slug}-front-door.p12"),
            "application/x-pkcs12".to_string(),
            p12_bytes,
        )
    };

    Ok(BrowserBundle {
        record,
        format: format.to_string(),
        filename,
        content_type,
        passphrase,
        bundle_bytes,
        ca_cert_pem,
    })
}

fn build_pkcs12(
    key_der: &[u8],
    leaf_der: &[u8],
    ca_der: &[u8],
    alias: &str,
    passphrase: &str,
) -> Result<Vec<u8>> {
    use p12_keystore::{Certificate, KeyStore, KeyStoreEntry, PrivateKey, PrivateKeyChain};
    let leaf = Certificate::from_der(leaf_der)
        .map_err(|e| Error::Internal(format!("p12 leaf cert: {e}")))?;
    let ca = Certificate::from_der(ca_der)
        .map_err(|e| Error::Internal(format!("p12 ca cert: {e}")))?;
    let key = PrivateKey::from_der(key_der)
        .map_err(|e| Error::Internal(format!("p12 private key: {e}")))?;
    let local_key_id = Sha256::digest(leaf_der)[..20].to_vec();
    let chain = PrivateKeyChain::new(local_key_id, key, vec![leaf, ca]);
    let mut ks = KeyStore::new();
    ks.add_entry(alias, KeyStoreEntry::PrivateKeyChain(chain));
    ks.writer(passphrase)
        .write()
        .map_err(|e| Error::Internal(format!("p12 encode: {e}")))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "homestead".to_string()
    } else {
        trimmed.to_string()
    }
}

fn uuid_v4_from_random() -> String {
    let mut b = rand::random::<[u8; 16]>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn build_mobileconfig(
    homestead_name: &str,
    label: &str,
    p12_bytes: &[u8],
    passphrase: &str,
    cert_id: &str,
) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(p12_bytes);
    let outer_uuid = uuid_v4_from_random();
    let inner_uuid = uuid_v4_from_random();
    let h_esc = xml_escape(homestead_name);
    let l_esc = xml_escape(label);
    let p_esc = xml_escape(passphrase);
    let id_esc = xml_escape(cert_id);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>PayloadContent</key>
  <array>
    <dict>
      <key>Password</key>
      <string>{p_esc}</string>
      <key>PayloadCertificateFileName</key>
      <string>homestead-front-door.p12</string>
      <key>PayloadContent</key>
      <data>{b64}</data>
      <key>PayloadDescription</key>
      <string>Device certificate for {h_esc} remote front door ({l_esc})</string>
      <key>PayloadDisplayName</key>
      <string>{h_esc} ({l_esc})</string>
      <key>PayloadIdentifier</key>
      <string>app.homestead.mtls.{id_esc}</string>
      <key>PayloadType</key>
      <string>com.apple.security.pkcs12</string>
      <key>PayloadUUID</key>
      <string>{inner_uuid}</string>
      <key>PayloadVersion</key>
      <integer>1</integer>
    </dict>
  </array>
  <key>PayloadDescription</key>
  <string>Installs a client certificate so this device can reach {h_esc} through its mTLS-protected front door.</string>
  <key>PayloadDisplayName</key>
  <string>{h_esc} Front Door Access</string>
  <key>PayloadIdentifier</key>
  <string>app.homestead.mtls.profile.{id_esc}</string>
  <key>PayloadRemovalDisallowed</key>
  <false/>
  <key>PayloadType</key>
  <string>Configuration</string>
  <key>PayloadUUID</key>
  <string>{outer_uuid}</string>
  <key>PayloadVersion</key>
  <integer>1</integer>
</dict>
</plist>
"#
    )
}

/// Live `rustls` client-certificate verifier for the relay front door.
///
/// Reads `front_door_mtls` dynamically on each TLS handshake so toggling mTLS
/// on/off or revoking a cert takes effect immediately without restarting the
/// relay link.
#[derive(Debug)]
pub struct HomesteadClientCertVerifier {
    hub: Weak<Hub>,
    inner: Arc<dyn ClientCertVerifier>,
}

impl HomesteadClientCertVerifier {
    pub fn new(hub: &Arc<Hub>) -> Result<Arc<Self>> {
        let (_cert_pem, _key_pem, ca_der) = ensure_client_ca(hub)?;
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(ca_der))
            .map_err(|e| Error::Internal(format!("root store add CA: {e}")))?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let inner = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .map_err(|e| Error::Internal(format!("WebPkiClientVerifier: {e}")))?;
        Ok(Arc::new(Self {
            hub: Arc::downgrade(hub),
            inner,
        }))
    }

    fn is_required(&self) -> bool {
        self.hub
            .upgrade()
            .is_some_and(|h| MtlsMode::load(&h) == MtlsMode::Required)
    }
}

impl ClientCertVerifier for HomesteadClientCertVerifier {
    fn offer_client_auth(&self) -> bool {
        self.is_required()
    }

    fn client_auth_mandatory(&self) -> bool {
        self.is_required()
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        self.inner.root_hint_subjects()
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, rustls::Error> {
        let verified = self
            .inner
            .verify_client_cert(end_entity, intermediates, now)?;
        let Some(hub) = self.hub.upgrade() else {
            return Err(rustls::Error::General("hub shut down".into()));
        };
        let fp = cert_fingerprint_hex(end_entity.as_ref());
        match hub.store.find_active_client_cert_by_fingerprint(&fp) {
            Ok(Some(_)) => {
                let _ = hub.store.touch_client_cert(&fp);
                Ok(verified)
            }
            Ok(None) => Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::Revoked,
            )),
            Err(_) => Err(rustls::Error::General(
                "failed to check client certificate status".into(),
            )),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Looks up the active `FrontDoorClientCert` metadata for the peer leaf cert on
/// a completed `rustls` server connection, if one was presented.
pub fn peer_client_cert(
    hub: &Hub,
    peer_certs: Option<&[CertificateDer<'_>]>,
) -> Option<FrontDoorClientCert> {
    let leaf = peer_certs?.first()?;
    let fp = cert_fingerprint_hex(leaf.as_ref());
    let rec = hub
        .store
        .find_active_client_cert_by_fingerprint(&fp)
        .ok()??;
    Some(FrontDoorClientCert {
        id: rec.id,
        person: rec.person,
        app_id: rec.app_id,
        fingerprint: rec.fingerprint,
    })
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

/// `POST /v1/sessions/current:issueClientCert`
///
/// Home-network only. Issues a front-door mTLS client certificate:
/// - **Native apps / CLI / MCP:** caller supplies `csr_pem`; requires approved
///   app scopes (for `Principal::App`) and non-guest role (`Admin` or `Member`).
/// - **Browsers:** `Principal::Person` (non-guest) without `csr_pem` receives a
///   one-click `.p12` or `.mobileconfig` bundle.
pub async fn issue_client_cert(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    if headers.get("x-homestead-via-front-door").is_some() {
        return Err(ApiError(Error::PermissionDenied(
            "device certificates can only be issued on your home network".into(),
        )));
    }
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    let csr_pem = body
        .get("csr_pem")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let custom_label = body
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match &who {
        Principal::App {
            id: app_id,
            scopes,
            person,
            ..
        } => {
            let Some((pid, role)) = person else {
                return Err(ApiError(Error::PermissionDenied(
                    "app must be acting for a household member to enroll a device certificate"
                        .into(),
                )));
            };
            if *role == Role::Guest {
                return Err(ApiError(Error::PermissionDenied(
                    "guests cannot enroll front-door device certificates".into(),
                )));
            }
            if scopes.is_empty() {
                return Err(ApiError(Error::PermissionDenied(
                    "this app is still waiting for admin approval before enrolling a device certificate"
                        .into(),
                )));
            }
            let Some(csr) = csr_pem else {
                return Err(ApiError(Error::invalid(
                    "apps must submit csr_pem so the private key stays on the device",
                )));
            };
            let connection_id = raw_token(&headers)
                .and_then(|t| hub.store.token_connection_id(t).ok().flatten());
            let app_label = hub
                .store
                .app(app_id)
                .ok()
                .map(|a| a.display_name)
                .unwrap_or_else(|| app_id.clone());
            let label = custom_label.unwrap_or(&app_label);
            let person_path = format!("people/{pid}");
            let (record, cert_pem, ca_cert_pem) = issue_from_csr(
                &hub,
                csr,
                &person_path,
                Some(app_id),
                connection_id.as_deref(),
                label,
                "app",
            )?;
            hub.store.log_auth(
                &who.path(),
                "front_door.mtls.issue",
                &format!("client-certs/{}", record.id),
            )?;
            ok_json(json!({
                "cert": record.to_json(),
                "cert_pem": cert_pem,
                "ca_cert_pem": ca_cert_pem,
            }))
        }
        Principal::Person { id, role } => {
            if *role == Role::Guest {
                return Err(ApiError(Error::PermissionDenied(
                    "guests cannot enroll front-door device certificates".into(),
                )));
            }
            let person_path = format!("people/{id}");
            if let Some(csr) = csr_pem {
                let label = custom_label.unwrap_or("Device");
                let (record, cert_pem, ca_cert_pem) =
                    issue_from_csr(&hub, csr, &person_path, None, None, label, "app")?;
                hub.store.log_auth(
                    &person_path,
                    "front_door.mtls.issue",
                    &format!("client-certs/{}", record.id),
                )?;
                return ok_json(json!({
                    "cert": record.to_json(),
                    "cert_pem": cert_pem,
                    "ca_cert_pem": ca_cert_pem,
                }));
            }
            let format = body
                .get("format")
                .and_then(Value::as_str)
                .unwrap_or("p12");
            let label = custom_label.unwrap_or("Browser");
            let bundle = issue_browser_bundle(&hub, &person_path, label, format)?;
            hub.store.log_auth(
                &person_path,
                "front_door.mtls.issue",
                &format!("client-certs/{}", bundle.record.id),
            )?;
            let bundle_b64 = base64::engine::general_purpose::STANDARD.encode(&bundle.bundle_bytes);
            ok_json(json!({
                "cert": bundle.record.to_json(),
                "format": bundle.format,
                "filename": bundle.filename,
                "content_type": bundle.content_type,
                "passphrase": bundle.passphrase,
                "bundle_base64": bundle_b64,
                "ca_cert_pem": bundle.ca_cert_pem,
            }))
        }
        Principal::Share { .. } => Err(ApiError(Error::PermissionDenied(
            "shared links cannot enroll device certificates".into(),
        ))),
    }
}

/// `GET /v1/homestead/front-door/client-certs`
///
/// Admins see all household client certs; members see their own.
pub async fn list_client_certs(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    let filter = match &who {
        Principal::Person {
            role: Role::Admin, ..
        } => None,
        Principal::Person {
            id,
            role: Role::Member,
        } => Some(format!("people/{id}")),
        _ => {
            return Err(ApiError(Error::PermissionDenied(
                "only household members can view device certificates".into(),
            )));
        }
    };
    let certs = hub.store.list_client_certs(filter.as_deref())?;
    ok_json(json!({
        "results": certs.iter().map(ClientCert::to_json).collect::<Vec<_>>(),
    }))
}

/// `DELETE /v1/homestead/front-door/client-certs/{id}`
///
/// Revokes a client certificate immediately. Admins can revoke any cert;
/// members can revoke their own.
pub async fn revoke_client_cert(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let cert = hub.store.get_client_cert(&id)?;
    let allowed = match &who {
        Principal::Person {
            role: Role::Admin, ..
        } => true,
        Principal::Person {
            id: pid,
            role: Role::Member,
        } => cert.person == format!("people/{pid}"),
        _ => false,
    };
    if !allowed {
        return Err(ApiError(Error::PermissionDenied(
            "you can only revoke your own device certificates".into(),
        )));
    }
    let revoked = hub.store.revoke_client_cert(&id)?;
    hub.store.log_auth(
        &who.path(),
        "front_door.mtls.revoke",
        &format!("client-certs/{}", revoked.id),
    )?;
    ok_json(revoked.to_json())
}
