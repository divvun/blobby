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

// [spec:blobby:req:cli.rm/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn rm_deletes_in_order_and_stops_when_refused() {
    let blobby = blobby().await;
    for stored in ["a.wav", "b.wav", "c.wav"] {
        blobby.put(&path(stored), b"RIFF").await;
    }
    let member = Cli::new(&blobby, "speech-sme", &github_user()).await;
    let refused = store::rm(
        &member.signed_in,
        &name("sme"),
        &[path("a.wav")],
        &mut Vec::new(),
    )
    .await;
    assert!(
        matches!(&refused, Err(CliError::Delete { path, source }) if path.as_str() == "a.wav" && source.code() == Some(ErrorCode::Forbidden)),
        "{refused:?}"
    );
    assert!(blobby.holds(&path("a.wav")).await);

    let admin = github_user();
    let cli = Cli::new(&blobby, "speech-admins", &admin).await;
    let mut notes = Vec::new();
    let stopped = store::rm(
        &cli.signed_in,
        &name("sme"),
        &[path("a.wav"), path("never.wav"), path("c.wav")],
        &mut notes,
    )
    .await;
    assert!(
        matches!(&stopped, Err(CliError::Delete { path, source }) if path.as_str() == "never.wav" && source.code() == Some(ErrorCode::NotFound)),
        "{stopped:?}"
    );
    assert!(!blobby.holds(&path("a.wav")).await);
    assert!(blobby.holds(&path("c.wav")).await, "deleting stopped");
    assert_eq!(
        String::from_utf8(notes).unwrap(),
        "Deleted a.wav from sme\n"
    );

    store::rm(
        &cli.signed_in,
        &name("sme"),
        &[path("b.wav"), path("c.wav")],
        &mut Vec::new(),
    )
    .await
    .unwrap();
    assert!(!blobby.holds(&path("b.wav")).await);
    assert!(!blobby.holds(&path("c.wav")).await);
    assert_eq!(
        blobby.audited(&admin.login).await,
        [
            row("login", None, None),
            row("delete", Some("sme"), Some("a.wav")),
            row("delete", Some("sme"), Some("b.wav")),
            row("delete", Some("sme"), Some("c.wav")),
        ]
    );
}
