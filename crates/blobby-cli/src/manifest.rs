//! Manifests that pin a dataset, and downloads of exactly what one lists.

use std::{
    io::{self, Write},
    path::Path,
};

use blobby_azure::{BlobInfo, Blobs};
use blobby_core::{
    BlobPath, StoreName,
    manifest::{Manifest, ManifestEntry},
};

use crate::{
    CliError, SignedIn,
    report::Report,
    transfer::{ReadLink, Wanted, fetch_all, stored_at},
};

/// The manifest of `stored`, refusing files it could not pin.
// [spec:blobby:req:cli.manifest.write]
pub fn pin(store: &StoreName, stored: Vec<BlobInfo>) -> Result<Manifest, CliError> {
    let mut entries = Vec::with_capacity(stored.len());
    for blob in stored {
        let path = BlobPath::parse(&blob.name).map_err(|_| {
            CliError::Unpinnable(format!("{:?} is not a valid blobby path", blob.name))
        })?;
        let blake3 = blob
            .blake3
            .ok_or_else(|| CliError::Unpinnable(format!("{path} has no recorded BLAKE3 hash")))?;
        entries.push(ManifestEntry {
            path,
            size: blob.size,
            blake3,
        });
    }
    Ok(Manifest::new(store.clone(), entries)?)
}

/// Writes `text` to `file` through a temporary file beside it.
// [spec:blobby:req:cli.manifest.write]
fn replace_file(file: &Path, text: &str) -> io::Result<()> {
    let directory = match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut partial = tempfile::Builder::new()
        .prefix(".blobby-manifest-")
        .tempfile_in(directory)?;
    partial.write_all(text.as_bytes())?;
    partial.as_file().sync_all()?;
    partial.persist(file).map_err(|error| error.error)?;
    Ok(())
}

// [spec:blobby:req:cli.manifest.write]
pub async fn manifest(
    signed_in: &SignedIn,
    store: &StoreName,
    paths: &[BlobPath],
    output: Option<&Path>,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let link = ReadLink::new(signed_in, store);
    let stored = stored_at(&Blobs::default(), &link, paths).await?;
    let text = pin(store, stored)?.to_text();
    match output {
        Some(file) => replace_file(file, &text).map_err(|source| CliError::Local {
            path: file.to_owned(),
            source,
        }),
        None => {
            out.write_all(text.as_bytes())?;
            out.flush()?;
            Ok(())
        }
    }
}

// [spec:blobby:req:cli.manifest.download]
pub async fn download_manifest(
    signed_in: &SignedIn,
    file: &Path,
    to: &Path,
    report: &mut Report<impl Write>,
) -> Result<(), CliError> {
    let text = std::fs::read_to_string(file).map_err(|source| CliError::Local {
        path: file.to_owned(),
        source,
    })?;
    let manifest = Manifest::parse(&text)?;
    let entries = manifest.entries();
    report.start(entries.len(), entries.iter().map(|entry| entry.size).sum());
    let wanted = entries
        .iter()
        .map(|entry| Wanted {
            path: entry.path.clone(),
            size: entry.size,
            blake3: Some(entry.blake3),
        })
        .collect();
    let link = ReadLink::new(signed_in, manifest.store());
    fetch_all(&Blobs::default(), &link, wanted, to, report)
        .await?
        .conclude(report, "downloaded")
}

#[cfg(test)]
mod tests {
    use blobby_core::Blake3Hash;

    use super::*;

    fn blob(name: &str, contents: &[u8], hashed: bool) -> BlobInfo {
        BlobInfo {
            name: name.to_owned(),
            size: contents.len() as u64,
            blake3: hashed.then(|| Blake3Hash::of_reader(contents).unwrap()),
        }
    }

    // [spec:blobby:req:cli.manifest.write/test]
    #[test]
    fn only_hashed_valid_files_are_pinned() {
        let sme = StoreName::parse("sme").unwrap();
        let manifest = pin(
            &sme,
            vec![blob("takes/b.wav", b"bb", true), blob("a.wav", b"a", true)],
        )
        .unwrap();
        assert_eq!(
            manifest.to_text(),
            format!(
                "blobby-manifest 1 sme\n{} 1 a.wav\n{} 2 takes/b.wav\n",
                Blake3Hash::of_reader(&b"a"[..]).unwrap(),
                Blake3Hash::of_reader(&b"bb"[..]).unwrap()
            )
        );
        let unhashed = pin(&sme, vec![blob("old.wav", b"old", false)]);
        assert!(matches!(&unhashed, Err(CliError::Unpinnable(why)) if why.contains("old.wav")));
        let unnamed = pin(&sme, vec![blob("a//b", b"x", true)]);
        assert!(matches!(unnamed, Err(CliError::Unpinnable(_))));
    }

    // [spec:blobby:req:cli.manifest.write/test]
    #[test]
    fn manifest_files_are_replaced_whole() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data.manifest");
        std::fs::write(&file, "old").unwrap();
        replace_file(&file, "blobby-manifest 1 sme\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "blobby-manifest 1 sme\n"
        );
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "no temporary file is left behind");
    }
}
