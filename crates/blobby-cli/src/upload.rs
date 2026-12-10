//! Putting local files into a store, each under a path worked out before anything is sent.

use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

use blobby_azure::{BlobError, Blobs};
use blobby_core::{Blake3Hash, BlobPath, StoreName, api::ErrorCode};
use futures_util::{StreamExt as _, stream};

use crate::{
    CliError, SignedIn,
    client::ClientError,
    transfer::{ReadLink, hash_of},
};

const UPLOADS_IN_FLIGHT: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub local: PathBuf,
    pub path: BlobPath,
}

/// Every file to upload, in path order, and what was passed over below named directories.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub files: Vec<Planned>,
    pub skipped: Vec<PathBuf>,
}

fn unreadable(path: &Path) -> impl FnOnce(io::Error) -> CliError + '_ {
    move |source| CliError::Local {
        path: path.to_owned(),
        source,
    }
}

// [spec:blobby:req:cli.upload.plan]
fn blob_path(root: &Path, file: &Path, folder: Option<&BlobPath>) -> Result<BlobPath, CliError> {
    let unnamable = || CliError::Unnamable(file.to_owned());
    let below = BlobPath::from_local(root, file).map_err(|_| unnamable())?;
    match folder {
        None => Ok(below),
        Some(folder) => BlobPath::parse(&format!("{folder}/{below}")).map_err(|_| unnamable()),
    }
}

// [spec:blobby:req:cli.upload.plan]
fn walk(
    dir: &Path,
    root: &Path,
    folder: Option<&BlobPath>,
    plan: &mut Vec<Planned>,
    skipped: &mut Vec<PathBuf>,
) -> Result<(), CliError> {
    let mut entries = fs::read_dir(dir)
        .and_then(|entries| entries.collect::<io::Result<Vec<_>>>())
        .map_err(unreadable(dir))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let local = entry.path();
        let kind = entry.file_type().map_err(unreadable(&local))?;
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            skipped.push(local);
        } else if kind.is_dir() {
            walk(&local, root, folder, plan, skipped)?;
        } else if kind.is_file() {
            let path = blob_path(root, &local, folder)?;
            plan.push(Planned { local, path });
        } else {
            skipped.push(local);
        }
    }
    Ok(())
}

/// Works out where each of `locals` goes below `folder`, refusing paths that cannot be blob
/// paths and two files that would share one.
// [spec:blobby:req:cli.upload.plan]
pub fn plan(locals: &[PathBuf], folder: Option<&BlobPath>) -> Result<Plan, CliError> {
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for named in locals {
        let local = fs::canonicalize(named).map_err(unreadable(named))?;
        let root = local
            .parent()
            .ok_or_else(|| CliError::Unnamable(named.clone()))?;
        if fs::metadata(&local).map_err(unreadable(named))?.is_dir() {
            walk(&local, root, folder, &mut files, &mut skipped)?;
        } else {
            let path = blob_path(root, &local, folder)?;
            files.push(Planned { local, path });
        }
    }
    let mut by_path: BTreeMap<BlobPath, Planned> = BTreeMap::new();
    for file in files {
        if let Some(first) = by_path.get(&file.path) {
            return Err(CliError::SamePath {
                path: file.path,
                first: first.local.clone(),
                second: file.local,
            });
        }
        by_path.insert(file.path.clone(), file);
    }
    Ok(Plan {
        files: by_path.into_values().collect(),
        skipped,
    })
}

enum Sent {
    Uploaded,
    AlreadyThere,
}

#[derive(Debug, thiserror::Error)]
enum SendError {
    #[error("a different file is already stored there, and is never replaced")]
    Conflict,
    #[error("could not read it: {0}")]
    Read(#[from] io::Error),
    #[error(transparent)]
    Server(#[from] ClientError),
    #[error(transparent)]
    Storage(#[from] BlobError),
}

/// Whether the file stored at `file.path` is the one that hashes to `hash`.
// [spec:blobby:req:cli.upload.send]
async fn compare(
    blobs: &Blobs,
    link: &ReadLink<'_>,
    file: &Planned,
    hash: Blake3Hash,
) -> Result<Sent, SendError> {
    let stored = blobs.properties(&link.url().await?, &file.path).await?;
    match stored.and_then(|stored| stored.blake3) {
        Some(stored) if stored == hash => Ok(Sent::AlreadyThere),
        _ => Err(SendError::Conflict),
    }
}

// [spec:blobby:req:cli.upload.send]
async fn send(
    signed_in: &SignedIn,
    store: &StoreName,
    blobs: &Blobs,
    link: &ReadLink<'_>,
    file: &Planned,
) -> Result<Sent, SendError> {
    let hash = hash_of(&file.local).await?;
    let upload = match signed_in.client.upload_link(store, &file.path).await {
        Ok(upload) => upload,
        Err(error) if error.code() == Some(ErrorCode::Conflict) => {
            return compare(blobs, link, file, hash).await;
        }
        Err(error) => return Err(error.into()),
    };
    match blobs
        .upload_file(&upload.url, &file.path, &file.local, hash)
        .await
    {
        Ok(()) => Ok(Sent::Uploaded),
        Err(BlobError::Exists(_)) => compare(blobs, link, file, hash).await,
        Err(error) => Err(error.into()),
    }
}

/// Server answers that no other file would escape.
// [spec:blobby:req:cli.upload.send]
fn stops_everything(error: &ClientError) -> bool {
    matches!(
        error.code(),
        Some(ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound)
    )
}

// [spec:blobby:req:cli.upload.plan]
// [spec:blobby:req:cli.upload.send]
pub async fn upload(
    signed_in: &SignedIn,
    store: &StoreName,
    locals: &[PathBuf],
    folder: Option<&BlobPath>,
    notes: &mut impl Write,
) -> Result<(), CliError> {
    let Plan { files, skipped } = plan(locals, folder)?;
    for local in &skipped {
        writeln!(
            notes,
            "Skipped {}, which is hidden or not a regular file",
            local.display()
        )?;
    }
    let total = files.len();
    let blobs = Blobs::default();
    let link = ReadLink::new(signed_in, store);
    let (mut uploaded, mut already, mut failed) = (0, 0, 0);
    let mut sends = stream::iter(files)
        .map(|file| {
            let (blobs, link) = (&blobs, &link);
            async move {
                let result = send(signed_in, store, blobs, link, &file).await;
                (file, result)
            }
        })
        .buffer_unordered(UPLOADS_IN_FLIGHT);
    while let Some((file, result)) = sends.next().await {
        match result {
            Ok(Sent::Uploaded) => {
                uploaded += 1;
                writeln!(notes, "Uploaded {} as {}", file.local.display(), file.path)?;
            }
            Ok(Sent::AlreadyThere) => {
                already += 1;
                writeln!(notes, "Skipped {}, already uploaded", file.path)?;
            }
            Err(SendError::Server(error)) if stops_everything(&error) => {
                return Err(error.into());
            }
            Err(error) => {
                failed += 1;
                writeln!(
                    notes,
                    "Could not upload {} as {}: {error}",
                    file.local.display(),
                    file.path
                )?;
            }
        }
    }
    writeln!(
        notes,
        "{uploaded} uploaded, {already} already there, {failed} failed"
    )?;
    if failed == 0 {
        Ok(())
    } else {
        Err(CliError::Incomplete { failed, total })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, files: &[&str]) {
        for file in files {
            let local = root.join(file);
            fs::create_dir_all(local.parent().unwrap()).unwrap();
            fs::write(local, file.as_bytes()).unwrap();
        }
    }

    fn paths(plan: &Plan) -> Vec<&str> {
        plan.files.iter().map(|file| file.path.as_str()).collect()
    }

    // [spec:blobby:req:cli.upload.plan/test]
    #[test]
    fn uploads_are_planned_below_each_named_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        tree(
            &root,
            &[
                "data/a.wav",
                "data/sub/b.wav",
                "data/.DS_Store",
                "data/.git/HEAD",
                "extra/c.wav",
                "extra/.hidden.wav",
            ],
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("extra"), root.join("data/elsewhere")).unwrap();

        let named = [root.join("data"), root.join("extra/c.wav")];
        let plan = plan(&named, None).unwrap();
        assert_eq!(paths(&plan), ["c.wav", "data/a.wav", "data/sub/b.wav"]);
        assert_eq!(plan.files[0].local, root.join("extra/c.wav"));
        assert!(plan.skipped.contains(&root.join("data/.DS_Store")));
        assert!(plan.skipped.contains(&root.join("data/.git")));
        #[cfg(unix)]
        assert!(plan.skipped.contains(&root.join("data/elsewhere")));

        let folder = BlobPath::parse("2026/batch").unwrap();
        let named = [root.join("data/sub"), root.join("extra/.hidden.wav")];
        let plan = super::plan(&named, Some(&folder)).unwrap();
        assert_eq!(
            paths(&plan),
            ["2026/batch/.hidden.wav", "2026/batch/sub/b.wav"]
        );
    }

    // [spec:blobby:req:cli.upload.plan/test]
    #[test]
    fn plans_refuse_shared_missing_or_unnamable_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        tree(&root, &["x/take.wav", "y/take.wav", "z/a\\b.wav"]);

        let shared = plan(&[root.join("x/take.wav"), root.join("y/take.wav")], None);
        assert!(
            matches!(&shared, Err(CliError::SamePath { path, .. }) if path.as_str() == "take.wav"),
            "{shared:?}"
        );
        let missing = plan(&[root.join("x"), root.join("nowhere")], None);
        assert!(matches!(missing, Err(CliError::Local { .. })));
        let unnamable = plan(&[root.join("z")], None);
        assert!(matches!(unnamable, Err(CliError::Unnamable(_))));
    }
}
