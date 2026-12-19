//! `homestead-remote-control`: zero-knowledge E2E-encrypted SNI-splicing proxy
//! for Homebase and Homestead.

#[tokio::main]
async fn main() {
    homestead_relay::cli::run_cli("homestead-remote-control").await;
}
