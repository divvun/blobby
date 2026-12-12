use std::process::Command;

// [spec:blobby:req:cli.rm/test]
#[test]
fn rm_refuses_invalid_paths_before_signing_in() {
    let dir = tempfile::tempdir().unwrap();
    let rm = Command::new(env!("CARGO_BIN_EXE_blobby"))
        .env("BLOBBY_CONFIG_DIR", dir.path())
        .args(["rm", "sme", "takes/one.wav", "../escape.wav"])
        .output()
        .unwrap();
    assert!(!rm.status.success());
    let stderr = String::from_utf8_lossy(&rm.stderr);
    assert!(stderr.contains("../escape.wav"), "{stderr}");
    assert!(!stderr.contains("not signed in"), "{stderr}");
}

// [spec:blobby:req:cli.manifest.download/test]
#[test]
fn manifest_downloads_take_no_store_or_paths() {
    let dir = tempfile::tempdir().unwrap();
    let blobby = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_blobby"))
            .env("BLOBBY_CONFIG_DIR", dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        &["download", "--manifest", "data.manifest", "sme"][..],
        &["download"][..],
    ] {
        let refused = blobby(args);
        assert!(!refused.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("Usage:"), "{stderr}");
    }
}

// [spec:blobby:req:cli.upload.dry-run/test]
#[test]
fn dry_runs_need_no_session_or_server() {
    let config = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("take.wav"), b"RIFF").unwrap();
    let local = data.path().join("take.wav");
    let dry = Command::new(env!("CARGO_BIN_EXE_blobby"))
        .env("BLOBBY_CONFIG_DIR", config.path())
        .env("BLOBBY_SERVER", "https://blobby.invalid/")
        .args(["upload", "sme", "--dry-run", "--to", "2026"])
        .arg(&local)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(dry.status.success(), "{stderr}");
    let stdout = String::from_utf8_lossy(&dry.stdout);
    assert!(stdout.ends_with(" -> 2026/take.wav\n"), "{stdout}");
    assert!(stderr.contains("Would upload 1 file, 4 bytes"), "{stderr}");

    let quiet = Command::new(env!("CARGO_BIN_EXE_blobby"))
        .env("BLOBBY_CONFIG_DIR", config.path())
        .args(["upload", "sme", "--dry-run", "-q"])
        .arg(&local)
        .output()
        .unwrap();
    assert!(quiet.status.success());
    assert!(
        quiet.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&quiet.stderr)
    );
}

// [spec:blobby:req:cli.store.create/test]
#[test]
fn store_names_are_refused_before_signing_in() {
    let dir = tempfile::tempdir().unwrap();
    for args in [["store", "create", "se"], ["store", "remove", "Sme"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_blobby"))
            .env("BLOBBY_CONFIG_DIR", dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("3 to 32"), "{stderr}");
        assert!(!stderr.contains("not signed in"), "{stderr}");
    }
}
