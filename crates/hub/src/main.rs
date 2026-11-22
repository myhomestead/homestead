//! `homestead-hub`: runs a family's Homestead on this computer.
//!
//! Usage: `homestead-hub [--db <path>] [--listen <addr>] [--origin <url>]`
//! Defaults: `homestead.db` in the current folder, 127.0.0.1:8787, and
//! `http://localhost:8787` as the origin passkeys are bound to.
//!
//! On first run it prints a one-time setup code. The desktop app passes it
//! to `POST /v1/homestead:setup`.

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

    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .unwrap_or_else(|e| {
            eprintln!("could not listen on {listen}: {e}");
            std::process::exit(1);
        });
    let running = homestead_hub::serve::start(&db, listener, &origin)
        .await
        .unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        });
    println!(
        "Homestead hub serving {db} at http://{}/v1 (origin {origin})",
        running.addr
    );
    match &running.setup_code {
        Some(code) => {
            println!("Not set up yet. Setup code: {code}");
            println!("To set it up, open {origin}/#setup={code}");
        }
        None => println!("Console: {origin}/"),
    }
    let _ = tokio::signal::ctrl_c().await;
}
