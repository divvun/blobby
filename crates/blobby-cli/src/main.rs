use std::{error::Error as _, io, path::PathBuf, process::ExitCode};

use blobby_cli::{
    CliError, login, logout, manifest,
    report::Report,
    session::SessionStore,
    signed_in,
    store::{self, LinkFormat},
    transfer, upload,
};
use blobby_core::{BlobPath, StoreName};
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

/// What an administrator does to a store.
#[derive(Subcommand)]
enum StoreCommand {
    /// Create a store, an empty container named like it
    Create { name: StoreName },
    /// Remove a store that holds nothing
    Remove { name: StoreName },
}

#[derive(Subcommand)]
enum Command {
    /// Sign in through GitHub in a browser, on this or any other device
    Login,
    /// Create or remove a store, as an administrator
    #[command(subcommand)]
    Store(StoreCommand),
    /// End the session and forget it on this computer
    Logout,
    /// Print a link that reads a store, for azcopy, rclone, or DVC
    Token {
        store: StoreName,
        /// How to print the link
        #[arg(long, value_enum, default_value_t)]
        format: LinkFormat,
    },
    /// List files and folders, or a whole store, with each file's BLAKE3 hash and size
    Ls {
        store: StoreName,
        /// Files and folders to list; the whole store when none is named
        paths: Vec<BlobPath>,
    },
    /// Upload files and directories, never replacing a stored file
    Upload {
        store: StoreName,
        /// Files and directories to upload; files and directories below a directory whose names
        /// start with `.` are left out
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// The folder in the store to upload into
        #[arg(long)]
        to: Option<BlobPath>,
        /// Print where each file would go, and upload nothing
        #[arg(long)]
        dry_run: bool,
        /// Say only what failed
        #[arg(long, short)]
        quiet: bool,
    },
    /// Download files and folders, a whole store, or exactly what a manifest lists, checking
    /// each file's BLAKE3 hash
    Download {
        #[arg(required_unless_present = "manifest")]
        store: Option<StoreName>,
        /// Files and folders to download; the whole store when none is named
        paths: Vec<BlobPath>,
        /// Download exactly the files this manifest lists, from the store it names
        #[arg(long, conflicts_with_all = ["store", "paths"])]
        manifest: Option<PathBuf>,
        /// The directory to download into
        #[arg(long, default_value = ".")]
        to: PathBuf,
        /// Say only what failed
        #[arg(long, short)]
        quiet: bool,
    },
    /// Write a manifest of files and folders, or a whole store, to pin a dataset
    Manifest {
        store: StoreName,
        /// Files and folders to include; the whole store when none is named
        paths: Vec<BlobPath>,
        /// Write the manifest to this file instead of standard output
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Delete files from a store, which only administrators may do
    Rm {
        store: StoreName,
        #[arg(required = true)]
        paths: Vec<BlobPath>,
        /// Say only what failed
        #[arg(long, short)]
        quiet: bool,
    },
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
        Command::Store(StoreCommand::Create { name }) => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            store::create(&signed_in, &name, &mut out).await
        }
        Command::Store(StoreCommand::Remove { name }) => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            store::remove(&signed_in, &name, &mut out).await
        }
        Command::Token { store, format } => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            store::token(&signed_in, &store, format, &mut io::stdout(), &mut out).await
        }
        Command::Ls { store, paths } => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            store::ls(&signed_in, &store, &paths, &mut io::stdout()).await
        }
        Command::Upload {
            files,
            to,
            dry_run: true,
            quiet,
            ..
        } => upload::dry_run(
            &files,
            to.as_ref(),
            &mut io::stdout(),
            &mut Report::new(io::stderr(), quiet),
        ),
        Command::Upload {
            store,
            files,
            to,
            dry_run: false,
            quiet,
        } => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            let mut report = Report::new(io::stderr(), quiet).with_terminal_bar();
            upload::upload(&signed_in, &store, &files, to.as_ref(), &mut report).await
        }
        Command::Download {
            store,
            paths,
            manifest: file,
            to,
            quiet,
        } => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            let mut report = Report::new(io::stderr(), quiet).with_terminal_bar();
            match (file, store) {
                (Some(file), _) => {
                    manifest::download_manifest(&signed_in, &file, &to, &mut report).await
                }
                (None, Some(store)) => {
                    transfer::download(&signed_in, &store, &paths, &to, &mut report).await
                }
                (None, None) => unreachable!("clap requires a store or a manifest"),
            }
        }
        Command::Manifest {
            store,
            paths,
            output,
        } => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            manifest::manifest(
                &signed_in,
                &store,
                &paths,
                output.as_deref(),
                &mut io::stdout(),
            )
            .await
        }
        Command::Rm {
            store,
            paths,
            quiet,
        } => {
            let signed_in = signed_in(&http, &sessions, args.server)?;
            store::rm(
                &signed_in,
                &store,
                &paths,
                &mut Report::new(io::stderr(), quiet),
            )
            .await
        }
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
