//! The blobby CLI against the whole server, over PostgreSQL and Azurite.
use blobby_test_support as support;

use blobby_azure::Blobs;
use blobby_cli::{
    CliError, SignedIn, manifest,
    report::Report,
    session::{SessionStore, StoredSession},
    signed_in,
    store::{self, LinkFormat},
    transfer::download,
    upload::upload,
};
use blobby_core::{Blake3Hash, BlobPath, api::ErrorCode};
use jiff::{SignedDuration, Timestamp};
use secrecy::SecretString;
use support::{
    github_user,
    server::{ACCESS_TEAM, ADMIN_TEAM, Blobby, blobby, row},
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

fn path(path: &str) -> BlobPath {
    BlobPath::parse(path).unwrap()
}

fn report() -> Report<Vec<u8>> {
    Report::new(Vec::new(), false)
}

fn said(report: Report<Vec<u8>>) -> String {
    String::from_utf8(report.into_lines()).unwrap()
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
    let cli = Cli::new(&blobby, ACCESS_TEAM, &user).await;

    let (mut out, mut notes) = (Vec::new(), Vec::new());
    store::token(
        &cli.signed_in,
        &blobby.sme,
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
        &support::store_name("sma"),
        LinkFormat::Url,
        &mut out,
        &mut Vec::new(),
    )
    .await;
    assert!(refused_with(refused, ErrorCode::NotFound));
    assert!(out.is_empty());
    assert_eq!(
        blobby.audited(&user.login).await,
        [
            row("login", None, None),
            row("read_link", Some(blobby.sme.as_str()), None)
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
    let member = Cli::new(&blobby, ACCESS_TEAM, &github_user()).await;
    let refused = store::rm(
        &member.signed_in,
        &blobby.sme,
        &[path("a.wav")],
        &mut report(),
    )
    .await;
    assert!(
        matches!(&refused, Err(CliError::Delete { path, source }) if path.as_str() == "a.wav" && source.code() == Some(ErrorCode::Forbidden)),
        "{refused:?}"
    );
    assert!(blobby.holds(&path("a.wav")).await);

    let admin = github_user();
    let cli = Cli::new(&blobby, ADMIN_TEAM, &admin).await;
    let mut notes = report();
    let stopped = store::rm(
        &cli.signed_in,
        &blobby.sme,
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
    assert_eq!(said(notes), format!("Deleted a.wav from {}\n", blobby.sme));

    store::rm(
        &cli.signed_in,
        &blobby.sme,
        &[path("b.wav"), path("c.wav")],
        &mut report(),
    )
    .await
    .unwrap();
    assert!(!blobby.holds(&path("b.wav")).await);
    assert!(!blobby.holds(&path("c.wav")).await);
    assert_eq!(
        blobby.audited(&admin.login).await,
        [
            row("login", None, None),
            row("delete", Some(blobby.sme.as_str()), Some("a.wav")),
            row("delete", Some(blobby.sme.as_str()), Some("b.wav")),
            row("delete", Some(blobby.sme.as_str()), Some("c.wav")),
        ]
    );
}

fn partials_below(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            found.extend(partials_below(&entry.path()));
        } else if entry.file_name().to_string_lossy().ends_with(".partial") {
            found.push(entry.path());
        }
    }
    found
}

// [spec:blobby:req:cli.download/test]
// [spec:blobby:req:cli.read-link/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn downloads_check_hashes_and_never_replace_files() {
    let blobby = blobby().await;
    blobby.put(&path("takes/one.wav"), b"take one").await;
    blobby.put(&path("takes/2026/two.wav"), b"take two").await;
    blobby.put(&path("notes.txt"), b"notes").await;
    blobby
        .put_recording(&path("old/unhashed.wav"), b"old", None)
        .await;
    let user = github_user();
    let cli = Cli::new(&blobby, ACCESS_TEAM, &user).await;
    let sme = blobby.sme.clone();
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path();

    let bar = indicatif::ProgressBar::hidden();
    let mut notes = report().with_bar(bar.clone());
    download(&cli.signed_in, &sme, &[path("takes")], to, &mut notes)
        .await
        .unwrap();
    assert_eq!((bar.position(), bar.length()), (16, Some(16)));
    assert_eq!(
        std::fs::read(to.join("takes/one.wav")).unwrap(),
        b"take one"
    );
    assert_eq!(
        std::fs::read(to.join("takes/2026/two.wav")).unwrap(),
        b"take two"
    );
    assert!(!to.join("notes.txt").exists());
    let notes = said(notes);
    assert!(
        notes.ends_with("2 downloaded, 0 already there, 0 failed\n"),
        "{notes}"
    );
    assert!(!notes.contains("sig="), "{notes}");

    let mut notes = report();
    download(
        &cli.signed_in,
        &sme,
        &[path("takes/one.wav")],
        to,
        &mut notes,
    )
    .await
    .unwrap();
    assert!(said(notes).contains("1 already there"));

    std::fs::write(to.join("takes/one.wav"), b"edited").unwrap();
    let conflict = download(&cli.signed_in, &sme, &[path("takes")], to, &mut report()).await;
    assert!(
        matches!(
            conflict,
            Err(CliError::Incomplete {
                failed: 1,
                total: 2
            })
        ),
        "{conflict:?}"
    );
    assert_eq!(std::fs::read(to.join("takes/one.wav")).unwrap(), b"edited");

    let missing = download(
        &cli.signed_in,
        &sme,
        &[path("notes.txt"), path("nothing")],
        to,
        &mut report(),
    )
    .await;
    assert!(matches!(&missing, Err(CliError::NothingAt(at)) if at.as_str() == "nothing"));
    assert!(
        !to.join("notes.txt").exists(),
        "nothing downloads when a path is wrong"
    );

    let whole = tempfile::tempdir().unwrap();
    let mut notes = report();
    download(&cli.signed_in, &sme, &[], whole.path(), &mut notes)
        .await
        .unwrap();
    let notes = said(notes);
    assert!(
        notes.contains("old/unhashed.wav has no recorded BLAKE3 hash"),
        "{notes}"
    );
    assert!(
        notes.ends_with("4 downloaded, 0 already there, 0 failed\n"),
        "{notes}"
    );
    assert_eq!(
        std::fs::read(whole.path().join("old/unhashed.wav")).unwrap(),
        b"old"
    );

    let wrong = Blake3Hash::of_reader(&b"something else"[..]).unwrap();
    blobby
        .put_recording(&path("bad/tampered.wav"), b"tampered", Some(wrong))
        .await;
    let mut notes = report();
    let tampered = download(&cli.signed_in, &sme, &[path("bad")], to, &mut notes).await;
    assert!(matches!(
        tampered,
        Err(CliError::Incomplete { failed: 1, .. })
    ));
    assert!(said(notes).contains("arrived with BLAKE3"));
    assert!(!to.join("bad/tampered.wav").exists());
    assert_eq!(partials_below(to), Vec::<std::path::PathBuf>::new());
    assert!(blobby.audited(&user.login).await.contains(&row(
        "read_link",
        Some(blobby.sme.as_str()),
        None
    )));
}

// [spec:blobby:req:cli.ls/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn ls_lists_hashes_sizes_and_paths_in_order() {
    let blobby = blobby().await;
    blobby.put(&path("takes/one.wav"), b"take one").await;
    blobby.put(&path("takes/2026/two.wav"), b"take two!").await;
    blobby.put(&path("takesmore.wav"), b"x").await;
    blobby.put_recording(&path("old.wav"), b"old", None).await;
    let cli = Cli::new(&blobby, ACCESS_TEAM, &github_user()).await;
    let sme = blobby.sme.clone();
    let hash = |contents: &[u8]| Blake3Hash::of_reader(contents).unwrap();

    let mut out = Vec::new();
    store::ls(&cli.signed_in, &sme, &[path("takes")], &mut out)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!(
            "{} 9 takes/2026/two.wav\n{} 8 takes/one.wav\n",
            hash(b"take two!"),
            hash(b"take one")
        )
    );

    let mut out = Vec::new();
    store::ls(&cli.signed_in, &sme, &[], &mut out)
        .await
        .unwrap();
    let out = String::from_utf8(out).unwrap();
    let paths: Vec<&str> = out
        .lines()
        .map(|line| line.rsplit(' ').next().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "old.wav",
            "takes/2026/two.wav",
            "takes/one.wav",
            "takesmore.wav"
        ]
    );
    assert!(out.starts_with("- 3 old.wav\n"));

    let mut out = Vec::new();
    let missing = store::ls(
        &cli.signed_in,
        &sme,
        &[path("takes"), path("gone")],
        &mut out,
    )
    .await;
    assert!(matches!(&missing, Err(CliError::NothingAt(at)) if at.as_str() == "gone"));
    assert!(out.is_empty());
}

// [spec:blobby:req:cli.upload.send+1/test]
// [spec:blobby:req:cli.upload.plan/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn uploads_record_hashes_and_never_replace_files() {
    let blobby = blobby().await;
    let dir = tempfile::tempdir().unwrap();
    let takes = dir.path().join("takes");
    let named = [takes.clone()];
    std::fs::create_dir_all(takes.join("2026")).unwrap();
    std::fs::write(takes.join("one.wav"), b"take one").unwrap();
    std::fs::write(takes.join("2026/two.wav"), vec![7; 3 * 1024 * 1024]).unwrap();
    std::fs::write(takes.join(".DS_Store"), b"junk").unwrap();
    let user = github_user();
    let cli = Cli::new(&blobby, ACCESS_TEAM, &user).await;
    let sme = blobby.sme.clone();
    let batch = path("batch");

    let bar = indicatif::ProgressBar::hidden();
    let mut notes = report().with_bar(bar.clone());
    upload(&cli.signed_in, &sme, &named, Some(&batch), &mut notes)
        .await
        .unwrap();
    assert_eq!(bar.position(), 3 * 1024 * 1024 + 8);
    assert_eq!(bar.length(), Some(3 * 1024 * 1024 + 8));
    let notes = said(notes);
    assert!(notes.contains(".DS_Store, which is hidden"), "{notes}");
    assert!(
        notes.ends_with("2 uploaded, 0 already there, 0 failed\n"),
        "{notes}"
    );
    let mut listed = Vec::new();
    store::ls(&cli.signed_in, &sme, &[], &mut listed)
        .await
        .unwrap();
    let hash = |contents: &[u8]| Blake3Hash::of_reader(contents).unwrap();
    assert_eq!(
        String::from_utf8(listed).unwrap(),
        format!(
            "{} 3145728 batch/takes/2026/two.wav\n{} 8 batch/takes/one.wav\n",
            hash(&vec![7; 3 * 1024 * 1024]),
            hash(b"take one")
        )
    );

    let mut notes = report();
    upload(&cli.signed_in, &sme, &named, Some(&batch), &mut notes)
        .await
        .unwrap();
    assert!(said(notes).ends_with("0 uploaded, 2 already there, 0 failed\n"));

    std::fs::write(takes.join("one.wav"), b"take one, edited").unwrap();
    let mut notes = report();
    let conflict = upload(&cli.signed_in, &sme, &named, Some(&batch), &mut notes).await;
    assert!(
        matches!(
            conflict,
            Err(CliError::Incomplete {
                failed: 1,
                total: 2
            })
        ),
        "{conflict:?}"
    );
    assert!(said(notes).contains("never replaced"));
    let mut fetched = Vec::new();
    blobby_azure::Blobs::default()
        .download(
            &blobby_cli::transfer::ReadLink::new(&cli.signed_in, &sme)
                .url()
                .await
                .unwrap(),
            &path("batch/takes/one.wav"),
            &mut fetched,
        )
        .await
        .unwrap();
    assert_eq!(fetched, b"take one");

    let missing = support::store_name("sma");
    let refused = upload(&cli.signed_in, &missing, &named, None, &mut report()).await;
    assert!(
        matches!(&refused, Err(CliError::Client(error)) if error.code() == Some(ErrorCode::NotFound)),
        "{refused:?}"
    );
    let uploads = blobby
        .audited(&user.login)
        .await
        .into_iter()
        .filter(|(action, ..)| action == "upload_link")
        .count();
    assert_eq!(uploads, 2, "conflicts are refused before a link is given");
}

// [spec:blobby:req:cli.manifest.write/test]
// [spec:blobby:req:cli.manifest.download/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn manifests_pin_and_fetch_exactly_their_files() {
    let blobby = blobby().await;
    blobby.put(&path("takes/one.wav"), b"take one").await;
    blobby.put(&path("takes/two.wav"), b"take two").await;
    blobby.put(&path("other.wav"), b"other").await;
    let cli = Cli::new(&blobby, ACCESS_TEAM, &github_user()).await;
    let sme = blobby.sme.clone();
    let dir = tempfile::tempdir().unwrap();
    let pinned = dir.path().join("takes.manifest");

    let mut out = Vec::new();
    manifest::manifest(
        &cli.signed_in,
        &sme,
        &[path("takes")],
        Some(&pinned),
        &mut out,
    )
    .await
    .unwrap();
    assert!(out.is_empty());
    let text = std::fs::read_to_string(&pinned).unwrap();
    let hash = |contents: &[u8]| Blake3Hash::of_reader(contents).unwrap();
    assert_eq!(
        text,
        format!(
            "blobby-manifest 1 {sme}\n{} 8 takes/one.wav\n{} 8 takes/two.wav\n",
            hash(b"take one"),
            hash(b"take two")
        )
    );

    blobby.put(&path("takes/three.wav"), b"take three").await;
    let to = dir.path().join("data");
    let mut notes = report();
    manifest::download_manifest(&cli.signed_in, &pinned, &to, &mut notes)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(to.join("takes/one.wav")).unwrap(),
        b"take one"
    );
    assert_eq!(
        std::fs::read(to.join("takes/two.wav")).unwrap(),
        b"take two"
    );
    assert!(
        !to.join("takes/three.wav").exists(),
        "only what the manifest lists"
    );
    assert!(!to.join("other.wav").exists());

    let altered = dir.path().join("altered.manifest");
    std::fs::write(
        &altered,
        text.replace(&hash(b"take two").to_string(), &hash(b"take 2").to_string()),
    )
    .unwrap();
    let elsewhere = dir.path().join("elsewhere");
    let mut notes = report();
    let mismatch =
        manifest::download_manifest(&cli.signed_in, &altered, &elsewhere, &mut notes).await;
    assert!(
        matches!(
            mismatch,
            Err(CliError::Incomplete {
                failed: 1,
                total: 2
            })
        ),
        "{mismatch:?}"
    );
    assert!(said(notes).contains("arrived with BLAKE3"));
    assert!(elsewhere.join("takes/one.wav").exists());
    assert!(!elsewhere.join("takes/two.wav").exists());
    let kept = manifest::download_manifest(&cli.signed_in, &altered, &to, &mut report()).await;
    assert!(
        matches!(kept, Err(CliError::Incomplete { failed: 1, .. })),
        "a file the manifest disagrees with is a conflict"
    );

    std::fs::write(&altered, format!("blobby-manifest 1 {sme}\nnot a line\n")).unwrap();
    let malformed =
        manifest::download_manifest(&cli.signed_in, &altered, &elsewhere, &mut report()).await;
    assert!(matches!(malformed, Err(CliError::Manifest(_))));

    blobby.put_recording(&path("old.wav"), b"old", None).await;
    let mut out = Vec::new();
    let unpinnable = manifest::manifest(&cli.signed_in, &sme, &[], None, &mut out).await;
    assert!(matches!(&unpinnable, Err(CliError::Unpinnable(why)) if why.contains("old.wav")));
    assert!(out.is_empty());
}

// [spec:blobby:req:cli.store.create/test]
// [spec:blobby:req:cli.store.remove/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn admins_manage_stores_from_the_command_line() {
    let blobby = blobby().await;
    let admin = Cli::new(&blobby, ADMIN_TEAM, &github_user()).await;
    let member = Cli::new(&blobby, ACCESS_TEAM, &github_user()).await;
    let sma = support::store_name("sma");

    let refused = store::create(&member.signed_in, &sma, &mut Vec::new()).await;
    assert!(refused_with(refused, ErrorCode::Forbidden));
    let mut notes = Vec::new();
    store::create(&admin.signed_in, &sma, &mut notes)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(notes).unwrap(),
        format!("Created the store {sma}\n")
    );
    let again = store::create(&admin.signed_in, &sma, &mut Vec::new()).await;
    assert!(refused_with(again, ErrorCode::Conflict));

    blobby.put(&path("a.wav"), b"RIFF").await;
    let full = store::remove(&admin.signed_in, &blobby.sme, &mut Vec::new()).await;
    assert!(
        matches!(&full, Err(CliError::StoreNotEmpty(store)) if *store == blobby.sme),
        "{full:?}"
    );
    let mut notes = Vec::new();
    store::remove(&admin.signed_in, &sma, &mut notes)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(notes).unwrap(),
        format!("Removed the store {sma}\n")
    );
    let gone = store::remove(&admin.signed_in, &sma, &mut Vec::new()).await;
    assert!(refused_with(gone, ErrorCode::NotFound));
}
