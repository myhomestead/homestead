//! `homestead-hub`: runs a family's Homestead on this computer.
//!
//! Usage: `homestead-hub [--db <path>] [--listen <addr>]`
//! Defaults: `homestead.db` in the current folder, listening on 127.0.0.1:8787.

use std::sync::Arc;

use homestead_core::Store;

#[tokio::main]
async fn main() {
    let mut db = String::from("homestead.db");
    let mut listen = String::from("127.0.0.1:8787");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = args.next().expect("--db needs a path"),
            "--listen" => listen = args.next().expect("--listen needs an address"),
            "-h" | "--help" => {
                println!("homestead-hub [--db <path>] [--listen <addr>]");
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
    let app = homestead_hub::router(Arc::new(store));
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .unwrap_or_else(|e| {
            eprintln!("could not listen on {listen}: {e}");
            std::process::exit(1);
        });
    println!("Homestead hub serving {db} at http://{listen}/v1");
    axum::serve(listener, app).await.expect("server error");
}
