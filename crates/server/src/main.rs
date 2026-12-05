//! Binary entry point: parse the CLI and dispatch to a command.

mod certs;
mod cli;
mod db;
mod gc;
mod permissions;
mod serve;

use anyhow::Result;
use clap::Parser;
use cli::{Cli, Command};
use serve::ServeArgs;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    dotenvy::dotenv().ok();
    init_tracing();
    // rustls is built with both `ring` and `aws-lc-rs` (via transitive deps),
    // so pick one provider explicitly before any TLS listener starts.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    match cli.command.unwrap_or(Command::Serve(ServeArgs::default())) {
        Command::Serve(args) => serve::run_serve(args).await,
        Command::Migrate => db::run_migrate().await,
        Command::GenCerts(args) => certs::run_gen_certs(args),
        Command::Gc => gc::run_gc().await,
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,messenger=debug,messenger_server=debug"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
}
