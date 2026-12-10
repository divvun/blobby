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
