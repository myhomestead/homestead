//! `homestead-relay`: the front door (alias for `homestead-remote-control`).

#[tokio::main]
async fn main() {
    homestead_relay::cli::run_cli("homestead-relay").await;
}
