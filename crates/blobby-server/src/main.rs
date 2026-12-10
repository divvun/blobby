use std::{path::PathBuf, process::ExitCode, sync::Arc};

use blobby_azure::Blobs;
use blobby_core::api::ServerInfo;
use blobby_server::{
    api::AppState,
    audit::Audit,
    config::Config,
    login::{Login, Sessions},
    permissions::TeamPermissions,
    server, startup,
};
use poem::{Server, listener::TcpListener};
use secrecy::ExposeSecret as _;
use tracing_subscriber::EnvFilter;
use trapezia::github::{
    GitHubApp, GitHubAppConfig, GitHubConfig, GitHubEndpoints, GitHubOAuth, PgLoginFlows,
};

const USAGE: &str = "usage: blobby-server <config.styx>, or set BLOBBY_CONFIG";

async fn run(path: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::load(&path)?;
    let pool = startup::connect_database(config.database_url.expose_secret())?;
    startup::ensure_containers(&config.azure, &config.stores).await?;

    let github = GitHubEndpoints::default();
    let oauth = GitHubOAuth::new(
        GitHubConfig::new(
            config.github.client_id.clone(),
            config.github.client_secret.clone(),
            config.public_url.join("auth/github/callback")?,
        ),
        PgLoginFlows::new(pool.clone(), "github_login_flows"),
    )?;
    let app = GitHubApp::new(GitHubAppConfig::new(
        config.github.client_id.clone(),
        config.github.private_key_pem.clone(),
        config.github.installation_id,
    ))?;
    let permissions = Arc::new(TeamPermissions::new(
        app,
        config.github.org.clone(),
        config.github.admin_team.clone(),
        config.stores.clone(),
    ));
    let sessions = Arc::new(Sessions::new(pool.clone(), "sessions"));
    let state = Arc::new(AppState {
        login: Login::new(oauth, permissions.clone(), pool.clone(), sessions.clone()),
        permissions,
        sessions,
        account: config.azure,
        stores: config.stores,
        link_lifetime: config.link_lifetime,
        audit: Audit::new(pool),
        info: ServerInfo {
            github_client_id: config.github.client_id,
            github_url: github.web,
        },
        blobs: Blobs::default(),
        public_url: config.public_url,
    });

    tracing::info!(listen = %config.listen, "blobby is serving");
    Server::new(TcpListener::bind(config.listen))
        .run(server::app(state))
        .await?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let Some(path) = std::env::args_os()
        .nth(1)
        .or_else(|| std::env::var_os("BLOBBY_CONFIG"))
        .map(PathBuf::from)
    else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(path).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(error = %error, "blobby stopped");
            ExitCode::FAILURE
        }
    }
}
