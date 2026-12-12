//! The `blobby` binary itself against the whole server, over PostgreSQL and Azurite, with its
//! standard error piped and on a terminal.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

use blobby_cli::session::{SessionStore, StoredSession};
use blobby_test_support::{
    github_user,
    server::{ACCESS_TEAM, Blobby, blobby},
};
use jiff::{SignedDuration, Timestamp};
use secrecy::SecretString;
use tempfile::TempDir;

const BIG: usize = 20 * 1024 * 1024;

/// A configuration directory holding a session for a member of the access team.
async fn signed_in(blobby: &Blobby) -> TempDir {
    let server = blobby.listen().await;
    let user = github_user();
    let token = blobby.session_in(ACCESS_TEAM, &user).await;
    let config = tempfile::tempdir().unwrap();
    SessionStore::new(config.path().to_owned())
        .save(&StoredSession {
            server,
            token: SecretString::from(token),
            login: user.login,
            expires_at: Timestamp::now() + SignedDuration::from_hours(1),
        })
        .unwrap();
    config
}

fn blobby_command(config: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_blobby"));
    command
        .env("BLOBBY_CONFIG_DIR", config)
        .env_remove("BLOBBY_SERVER")
        .args(args);
    command
}

/// The same command run by `script`, so its standard streams are an xterm, unless the command
/// sets `TERM` itself; its output is the terminal's transcript.
fn on_a_terminal(command: &Command) -> Command {
    let program = command.get_program().to_owned();
    let args: Vec<_> = command.get_args().map(ToOwned::to_owned).collect();
    let mut script = Command::new("script");
    if cfg!(target_os = "macos") {
        script.args(["-q", "/dev/null"]).arg(program).args(args);
    } else {
        let quote =
            |word: &std::ffi::OsStr| format!("'{}'", word.to_string_lossy().replace('\'', r"'\''"));
        let line: Vec<String> = std::iter::once(quote(&program))
            .chain(args.iter().map(|arg| quote(arg)))
            .collect();
        script.args(["-q", "-e", "-c", &line.join(" "), "/dev/null"]);
    }
    script.env("TERM", "xterm-256color");
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => script.env(key, value),
            None => script.env_remove(key),
        };
    }
    script
}

async fn run(mut command: Command) -> Output {
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn takes(root: &Path) -> PathBuf {
    let takes = root.join("takes");
    std::fs::create_dir_all(&takes).unwrap();
    std::fs::write(takes.join("one.wav"), b"take one").unwrap();
    let big: Vec<u8> = (0..BIG).map(|i| (i % 253) as u8).collect();
    std::fs::write(takes.join("big.wav"), big).unwrap();
    std::fs::write(takes.join(".DS_Store"), b"junk").unwrap();
    takes
}

// [spec:blobby:def:cli/test]
// [spec:blobby:req:cli.quiet/test]
// [spec:blobby:req:cli.upload.dry-run/test]
// [spec:blobby:req:cli.manifest.download/test]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run with scripts/test_docker.sh"]
async fn the_binary_moves_files_through_the_server() {
    let blobby = blobby().await;
    let sme = blobby.sme.to_string();
    let config = signed_in(&blobby).await;
    let config = config.path();
    let data = tempfile::tempdir().unwrap();
    let takes = takes(data.path());
    let takes = takes.to_str().unwrap();

    let dry = run(blobby_command(
        config,
        &["upload", sme.as_str(), takes, "--to", "batch", "--dry-run"],
    ))
    .await;
    assert!(dry.status.success(), "{}", text(&dry.stderr));
    assert_eq!(text(&dry.stdout).lines().count(), 2);
    assert!(!blobby.holds(&"batch/takes/one.wav".parse().unwrap()).await);

    let upload = run(blobby_command(
        config,
        &["upload", sme.as_str(), takes, "--to", "batch"],
    ))
    .await;
    let stderr = text(&upload.stderr);
    assert!(upload.status.success(), "{stderr}");
    assert!(
        stderr.contains("Skipped") && stderr.contains(".DS_Store"),
        "{stderr}"
    );
    assert!(
        stderr.ends_with("2 uploaded, 0 already there, 0 failed\n"),
        "{stderr}"
    );
    assert!(
        !stderr.contains('\x1b'),
        "no bar when standard error is piped"
    );

    let again = run(blobby_command(
        config,
        &["upload", sme.as_str(), takes, "--to", "batch", "-q"],
    ))
    .await;
    assert!(again.status.success());
    assert_eq!(text(&again.stderr), "", "quiet, and nothing failed");

    let ls = run(blobby_command(config, &["ls", sme.as_str(), "batch"])).await;
    let listed = text(&ls.stdout);
    assert!(
        listed.contains(&format!(" {BIG} batch/takes/big.wav\n")),
        "{listed}"
    );
    assert!(listed.contains(" 8 batch/takes/one.wav\n"), "{listed}");

    let pinned = data.path().join("batch.manifest");
    let manifest = run(blobby_command(
        config,
        &[
            "manifest",
            sme.as_str(),
            "batch",
            "--output",
            pinned.to_str().unwrap(),
        ],
    ))
    .await;
    assert!(manifest.status.success(), "{}", text(&manifest.stderr));
    let fetched = data.path().join("fetched");
    let download = run(blobby_command(
        config,
        &[
            "download",
            "--manifest",
            pinned.to_str().unwrap(),
            "--to",
            fetched.to_str().unwrap(),
        ],
    ))
    .await;
    assert!(download.status.success(), "{}", text(&download.stderr));
    assert_eq!(
        std::fs::read(fetched.join("batch/takes/one.wav")).unwrap(),
        b"take one"
    );

    let refused = run(blobby_command(
        config,
        &["download", sme.as_str(), "nothing-here"],
    ))
    .await;
    assert!(!refused.status.success());
    assert!(text(&refused.stderr).starts_with("blobby: nothing is stored at nothing-here"));
}

// [spec:blobby:req:cli.progress+2/test]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run with scripts/test_docker.sh"]
async fn terminals_get_a_progress_bar_that_clears() {
    let blobby = blobby().await;
    let sme = blobby.sme.to_string();
    let config = signed_in(&blobby).await;
    let config = config.path();
    let data = tempfile::tempdir().unwrap();
    let takes = takes(data.path());

    let upload = blobby_command(config, &["upload", sme.as_str(), takes.to_str().unwrap()]);
    let shown = run(on_a_terminal(&upload)).await;
    let transcript = text(&shown.stdout);
    assert!(shown.status.success(), "{transcript}");
    assert!(transcript.contains("/2 files ["), "{transcript:?}");
    assert!(transcript.contains(" left"), "{transcript:?}");
    assert!(
        !transcript.contains("0 B/0 B") && !transcript.contains("  ["),
        "no bar before the totals are known: {transcript:?}"
    );
    assert!(transcript.contains("MiB"), "{transcript:?}");
    assert!(
        transcript.contains("2 uploaded, 0 already there, 0 failed"),
        "{transcript:?}"
    );
    let summary = transcript.rfind("2 uploaded").unwrap();
    assert!(
        !transcript[summary..].contains(" files ["),
        "the bar is gone before the summary: {transcript:?}"
    );

    let fetched = data.path().join("fetched");
    let download = blobby_command(
        config,
        &[
            "download",
            sme.as_str(),
            "takes",
            "--to",
            fetched.to_str().unwrap(),
        ],
    );
    let shown = run(on_a_terminal(&download)).await;
    let transcript = text(&shown.stdout);
    assert!(shown.status.success(), "{transcript}");
    assert!(transcript.contains("/2 files ["), "{transcript:?}");
    assert_eq!(
        std::fs::metadata(fetched.join("takes/big.wav"))
            .unwrap()
            .len(),
        BIG as u64
    );

    let quiet = blobby_command(
        config,
        &[
            "download",
            sme.as_str(),
            "takes",
            "--to",
            fetched.to_str().unwrap(),
            "-q",
        ],
    );
    let shown = run(on_a_terminal(&quiet)).await;
    assert!(shown.status.success());
    assert!(
        !text(&shown.stdout).contains(" files ["),
        "quiet shows no bar"
    );

    let elsewhere = data.path().join("elsewhere");
    let mut dumb = blobby_command(
        config,
        &[
            "download",
            sme.as_str(),
            "takes",
            "--to",
            elsewhere.to_str().unwrap(),
        ],
    );
    dumb.env("TERM", "dumb");
    let shown = run(on_a_terminal(&dumb)).await;
    let transcript = text(&shown.stdout);
    assert!(shown.status.success(), "{transcript}");
    assert!(
        !transcript.contains(" files ["),
        "a dumb terminal gets no bar"
    );
    assert!(!transcript.contains('\x1b'), "{transcript:?}");
    assert!(
        transcript.contains("2 downloaded, 0 already there, 0 failed"),
        "{transcript:?}"
    );
}
