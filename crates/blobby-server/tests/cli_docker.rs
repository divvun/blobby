//! The blobby CLI against the whole server, over PostgreSQL and Azurite.
mod support;

use blobby_azure::Blobs;
use blobby_cli::{
    CliError, SignedIn,
    session::{SessionStore, StoredSession},
    signed_in,
    store::{self, LinkFormat},
};
use blobby_core::{BlobPath, StoreName, api::ErrorCode};
use jiff::{SignedDuration, Timestamp};
use secrecy::SecretString;
use support::{
    github_user,
    server::{Blobby, blobby, row},
};
use tempfile::TempDir;
use trapezia::github::GitHubUser;
use url::Url;

/// A CLI signed in to `blobby` as `user`, a member of `team`.
struct Cli {
    signed_in: SignedIn,
    _config: TempDir,
}

impl Cli {
    async fn new(blobby: &Blobby, team: &str, user: &GitHubUser) -> Self {
        let server = blobby.listen().await;
        let token = blobby.session_in(team, user).await;
        let config = tempfile::tempdir().unwrap();
        let sessions = SessionStore::new(config.path().to_owned());
        sessions
            .save(&StoredSession {
                server,
                token: SecretString::from(token),
                login: user.login.clone(),
                expires_at: Timestamp::now() + SignedDuration::from_hours(1),
            })
            .unwrap();
        let signed_in = signed_in(&reqwest::Client::new(), &sessions, None).unwrap();
        Self {
            signed_in,
            _config: config,
        }
    }
}

fn name(store: &str) -> StoreName {
    StoreName::parse(store).unwrap()
}

fn path(path: &str) -> BlobPath {
    BlobPath::parse(path).unwrap()
}

fn refused_with(result: Result<(), CliError>, code: ErrorCode) -> bool {
    matches!(result, Err(CliError::Client(error)) if error.code() == Some(code))
}

// [spec:blobby:req:cli.token/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn tokens_print_a_working_read_link() {
    let blobby = blobby().await;
    blobby.put(&path("takes/one.wav"), b"RIFF").await;
    let user = github_user();
    let cli = Cli::new(&blobby, "speech-sme", &user).await;

    let (mut out, mut notes) = (Vec::new(), Vec::new());
    store::token(
        &cli.signed_in,
        &name("sme"),
        LinkFormat::Url,
        &mut out,
        &mut notes,
    )
    .await
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().count(), 1);
    assert!(out.ends_with('\n'));
    let link = Url::parse(out.trim_end()).unwrap();
    let listed = Blobs::default().list(&link, None).await.unwrap();
    assert_eq!(listed[0].name, "takes/one.wav");
    assert!(String::from_utf8(notes).unwrap().contains("until"));

    let mut out = Vec::new();
    let refused = store::token(
        &cli.signed_in,
        &name("smj"),
        LinkFormat::Url,
        &mut out,
        &mut Vec::new(),
    )
    .await;
    assert!(refused_with(refused, ErrorCode::Forbidden));
    assert!(out.is_empty());
    assert_eq!(
        blobby.audited(&user.login).await,
        [
            row("login", None, None),
            row("read_link", Some("sme"), None)
        ]
    );
}
