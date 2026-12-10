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
