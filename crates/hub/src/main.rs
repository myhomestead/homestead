//! `homestead-hub`: runs a family's Homestead on this computer.
//!
//! Usage: `homestead-hub [--db <path>] [--listen <addr>] [--origin <url>]`
//! Defaults: `homestead.db` in the current folder, 127.0.0.1:8787, and
//! `http://localhost:8787` as the origin passkeys are bound to.
//!
//! On first run it prints a one-time setup code. The desktop app passes it
//! to `POST /v1/homestead:setup`.

use homestead_core::{ids, Store};
use homestead_hub::{Config, Hub};

#[tokio::main]
async fn main() {
    let mut db = String::from("homestead.db");
    let mut listen = String::from("127.0.0.1:8787");
    let mut origin = String::from("http://localhost:8787");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{name} needs a value");
                std::process::exit(2)
            })
        };
        match arg.as_str() {
            "--db" => db = value("--db"),
            "--listen" => listen = value("--listen"),
            "--origin" => origin = value("--origin"),
            "-h" | "--help" => {
                println!("homestead-hub [--db <path>] [--listen <addr>] [--origin <url>]");
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    let store = Store::open(&db).unwrap_or_else(|e| {
        eprintln!("could not open {db}: {e}");
        std::process::exit(1);
    });
    let needs_setup = store.needs_setup().unwrap_or(true);
    let local_key = homestead_hub::local_key_for(&db).unwrap_or_else(|e| {
        eprintln!("could not write the local sign-in key: {e}");
        std::process::exit(1);
    });
    let setup_code = needs_setup.then(|| ids::random(12));
    let hub = Hub::new(
        store,
        Config {
            origin: origin.clone(),
            setup_code: setup_code.clone(),
            sandbox: None,
            local_key: Some(local_key),
        },
    )
    .unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });

    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .unwrap_or_else(|e| {
            eprintln!("could not listen on {listen}: {e}");
            std::process::exit(1);
        });
    println!("Homestead hub serving {db} at http://{listen}/v1 (origin {origin})");
    if let Some(code) = setup_code {
        println!("Not set up yet. Setup code: {code}");
        println!("To set it up, open {origin}/#setup={code}");
    } else {
        println!("Console: {origin}/");
    }
    axum::serve(
        listener,
        homestead_hub::router(hub).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .expect("server error");
}
