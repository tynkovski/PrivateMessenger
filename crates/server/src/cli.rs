//! Command line interface.

use crate::certs::GenCertsArgs;
use crate::serve::ServeArgs;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "messenger", version, about = "Private messenger backend")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Run the HTTP/WebSocket server.
    Serve(ServeArgs),
    /// Apply database migrations and exit.
    Migrate,
    /// Generate a self-signed TLS certificate.
    GenCerts(GenCertsArgs),
    /// Remove uploaded files that no longer have a referrer.
    Gc,
}
