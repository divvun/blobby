//! Embeds the stylesheets and fonts of the vendored ndesign package, so the server serves the
//! web viewer's look from its own binary. Every file below `assets/` is listed, so a re-export
//! that adds or renames a font cannot leave one the stylesheet asks for unserved.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn files_below(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("the vendored ndesign assets can be read") {
        let path = entry.expect("a readable directory entry").path();
        if path.is_dir() {
            files_below(&path, found);
        } else if matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("css" | "woff2" | "txt")
        ) {
            found.push(path);
        }
    }
}

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let assets = manifest.join("../../vendor/ndesign-dioxus/assets");
    let assets = assets
        .canonicalize()
        .unwrap_or_else(|error| panic!("{}: {error}", assets.display()));
    println!("cargo::rerun-if-changed={}", assets.display());

    let mut files = Vec::new();
    files_below(&assets, &mut files);
    files.sort();
    let mut table = String::from("pub(crate) const NDESIGN_ASSETS: &[(&str, &[u8])] = &[\n");
    for file in files {
        let relative = file
            .strip_prefix(&assets)
            .expect("found below the assets")
            .to_str()
            .expect("asset names are UTF-8")
            .replace('\\', "/");
        table.push_str(&format!(
            "    ({relative:?}, include_bytes!({:?})),\n",
            file.display().to_string()
        ));
    }
    table.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by cargo"));
    fs::write(out.join("ndesign_assets.rs"), table).expect("OUT_DIR is writable");
}
