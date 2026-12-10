use std::{error::Error as _, io, process::ExitCode};

use blobby_cli::{CliError, login, logout, session::SessionStore};
use clap::{Parser, Subcommand};
use url::Url;

/// Sign in through GitHub and move speech data in and out of blobby stores.
#[derive(Parser)]
#[command(name = "blobby", version)]
// [spec:blobby:def:cli]
struct Args {
    /// The blobby server, such as https://blobby.example.org
    #[arg(long, env = "BLOBBY_SERVER", global = true)]
    server: Option<Url>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in through GitHub in a browser, on this or any other device
    Login,
    /// End the session and forget it on this computer
    Logout,
}

async fn run(args: Args) -> Result<(), CliError> {
    let http = reqwest::Client::builder()
        .user_agent(concat!("blobby/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| CliError::Client(error.into()))?;
    let sessions = SessionStore::locate()?;
    let mut out = io::stderr();
    match args.command {
        Command::Login => login(&http, &sessions, args.server, &mut out)
            .await
            .map(drop),
        Command::Logout => logout(&http, &sessions, args.server, &mut out).await,
    }
}

// [spec:blobby:def:cli]
#[tokio::main]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let mut message = error.to_string();
            let mut source = error.source();
            while let Some(cause) = source {
                message.push_str(&format!(": {cause}"));
                source = cause.source();
            }
            eprintln!("blobby: {message}");
            ExitCode::FAILURE
        }
    }
}
