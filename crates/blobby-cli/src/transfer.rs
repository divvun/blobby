//! Reading files out of a store through read links, checking each against its BLAKE3 hash.

use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::{Path, PathBuf},
};

use blobby_azure::{BlobError, BlobInfo, Blobs};
use blobby_core::{Blake3Hash, BlobPath, StoreName, api::LinkResponse};
use futures_util::{StreamExt as _, stream};
use jiff::{SignedDuration, Timestamp};
use tokio::sync::Mutex;
use url::Url;

use crate::{CliError, SignedIn, client::ClientError};

pub(crate) const LINK_MARGIN: SignedDuration = SignedDuration::from_mins(1);
const DOWNLOADS_IN_FLIGHT: usize = 8;

/// A read link to one store, replaced before it runs out.
// [spec:blobby:req:cli.read-link]
pub struct ReadLink<'a> {
    signed_in: &'a SignedIn,
    store: &'a StoreName,
    current: Mutex<Option<LinkResponse>>,
}

impl<'a> ReadLink<'a> {
    pub fn new(signed_in: &'a SignedIn, store: &'a StoreName) -> Self {
        Self {
            signed_in,
            store,
            current: Mutex::new(None),
        }
    }

    // [spec:blobby:req:cli.read-link]
    pub async fn url(&self) -> Result<Url, ClientError> {
        let mut current = self.current.lock().await;
        match &*current {
            Some(link) if link.expires_at > Timestamp::now() + LINK_MARGIN => Ok(link.url.clone()),
            _ => {
                let link = self.signed_in.client.read_link(self.store).await?;
                let url = link.url.clone();
                *current = Some(link);
                Ok(url)
            }
        }
    }
}

/// Every file at or below each of `paths`, or in the whole store for none, in path order.
// [spec:blobby:req:cli.download]
pub async fn stored_at(
    blobs: &Blobs,
    link: &ReadLink<'_>,
    paths: &[BlobPath],
) -> Result<Vec<BlobInfo>, CliError> {
    if paths.is_empty() {
        let mut all = blobs.list(&link.url().await?, None).await?;
        all.sort_by(|a, b| a.name.cmp(&b.name));
        return Ok(all);
    }
    let mut found = BTreeMap::new();
    for path in paths {
        let below = format!("{path}/");
        let listed = blobs.list(&link.url().await?, Some(path.as_str())).await?;
        let mut matched = false;
        for blob in listed {
            if blob.name == path.as_str() || blob.name.starts_with(&below) {
                matched = true;
                found.insert(blob.name.clone(), blob);
            }
        }
        if !matched {
            return Err(CliError::NothingAt(path.clone()));
        }
    }
    Ok(found.into_values().collect())
}

// [spec:blobby:req:cli.download]
pub fn local_path(to: &Path, path: &BlobPath) -> PathBuf {
    path.segments()
        .fold(to.to_owned(), |local, segment| local.join(segment))
}

/// A file to download, and the hash it must arrive with, when that is known.
#[derive(Clone, Debug)]
pub struct Wanted {
    pub path: BlobPath,
    pub blake3: Option<Blake3Hash>,
}

enum Fetched {
    Downloaded { size: u64, checked: bool },
    AlreadyThere,
}

#[derive(Debug, thiserror::Error)]
enum FetchError {
    #[error("{} already exists and differs from the stored file; it was left alone", .0.display())]
    Conflict(PathBuf),
    #[error(transparent)]
    Blob(#[from] BlobError),
    #[error(transparent)]
    Link(#[from] ClientError),
    #[error("could not write {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
}

fn writing(path: &Path) -> impl FnOnce(io::Error) -> FetchError + '_ {
    move |source| FetchError::Write {
        path: path.to_owned(),
        source,
    }
}

pub(crate) async fn hash_of(file: &Path) -> io::Result<Blake3Hash> {
    let file = file.to_owned();
    tokio::task::spawn_blocking(move || Blake3Hash::of_reader(std::fs::File::open(file)?))
        .await
        .map_err(io::Error::other)?
}

/// Whether `destination` already holds the file hashing to `expected`; a conflict when it holds
/// anything else.
// [spec:blobby:req:cli.download]
async fn already_there(
    destination: &Path,
    expected: Option<Blake3Hash>,
) -> Result<bool, FetchError> {
    if !tokio::fs::try_exists(destination)
        .await
        .map_err(writing(destination))?
    {
        return Ok(false);
    }
    let local = hash_of(destination).await.map_err(writing(destination))?;
    match expected {
        Some(expected) if expected == local => Ok(true),
        _ => Err(FetchError::Conflict(destination.to_owned())),
    }
}

// [spec:blobby:req:cli.download]
async fn fetch(
    blobs: &Blobs,
    link: &ReadLink<'_>,
    wanted: &Wanted,
    to: &Path,
) -> Result<Fetched, FetchError> {
    let destination = local_path(to, &wanted.path);
    if already_there(&destination, wanted.blake3).await? {
        return Ok(Fetched::AlreadyThere);
    }
    let directory = destination.parent().unwrap_or(to);
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(writing(directory))?;
    let partial = tempfile::Builder::new()
        .prefix(".blobby-")
        .suffix(".partial")
        .tempfile_in(directory)
        .map_err(writing(directory))?;
    let mut file = tokio::fs::File::from_std(
        partial
            .as_file()
            .try_clone()
            .map_err(writing(partial.path()))?,
    );
    let arrived = blobs
        .download(&link.url().await?, &wanted.path, &mut file)
        .await?;
    file.sync_all().await.map_err(writing(partial.path()))?;
    drop(file);
    if let Some(expected) = wanted.blake3
        && expected != arrived.blake3
    {
        return Err(BlobError::HashMismatch {
            path: wanted.path.clone(),
            expected,
            actual: arrived.blake3,
        }
        .into());
    }
    match partial.persist_noclobber(&destination) {
        Ok(_) => Ok(Fetched::Downloaded {
            size: arrived.size,
            checked: wanted.blake3.is_some() || arrived.verified,
        }),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            Err(FetchError::Conflict(destination))
        }
        Err(error) => Err(FetchError::Write {
            path: destination,
            source: error.error,
        }),
    }
}

/// Downloads each of `wanted` below `to`, a few at a time, saying how each went on `notes`.
// [spec:blobby:req:cli.download]
pub async fn fetch_all(
    blobs: &Blobs,
    link: &ReadLink<'_>,
    wanted: Vec<Wanted>,
    to: &Path,
    notes: &mut impl Write,
) -> Result<(), CliError> {
    let total = wanted.len();
    let (mut downloaded, mut skipped, mut failed) = (0, 0, 0);
    let mut fetches = stream::iter(wanted)
        .map(|wanted| async move {
            let result = fetch(blobs, link, &wanted, to).await;
            (wanted.path, result)
        })
        .buffer_unordered(DOWNLOADS_IN_FLIGHT);
    while let Some((path, result)) = fetches.next().await {
        match result {
            Ok(Fetched::Downloaded { size, checked }) => {
                downloaded += 1;
                writeln!(notes, "Downloaded {path} ({size} bytes)")?;
                if !checked {
                    writeln!(
                        notes,
                        "Warning: {path} has no recorded BLAKE3 hash, so it could not be checked"
                    )?;
                }
            }
            Ok(Fetched::AlreadyThere) => {
                skipped += 1;
                writeln!(notes, "Skipped {path}, already downloaded")?;
            }
            Err(error) => {
                failed += 1;
                writeln!(notes, "Could not download {path}: {error}")?;
            }
        }
    }
    writeln!(
        notes,
        "{downloaded} downloaded, {skipped} already there, {failed} failed"
    )?;
    if failed == 0 {
        Ok(())
    } else {
        Err(CliError::Incomplete { failed, total })
    }
}

// [spec:blobby:req:cli.download]
pub async fn download(
    signed_in: &SignedIn,
    store: &StoreName,
    paths: &[BlobPath],
    to: &Path,
    notes: &mut impl Write,
) -> Result<(), CliError> {
    let blobs = Blobs::default();
    let link = ReadLink::new(signed_in, store);
    let stored = stored_at(&blobs, &link, paths).await?;
    let mut wanted = Vec::with_capacity(stored.len());
    let mut unnamable = 0;
    for blob in stored {
        match BlobPath::parse(&blob.name) {
            Ok(path) => wanted.push(Wanted {
                path,
                blake3: blob.blake3,
            }),
            Err(_) => {
                unnamable += 1;
                writeln!(
                    notes,
                    "Skipped {:?}, which is not a valid blobby path",
                    blob.name
                )?;
            }
        }
    }
    let total = wanted.len() + unnamable;
    match fetch_all(&blobs, &link, wanted, to, notes).await {
        Ok(()) if unnamable == 0 => Ok(()),
        Ok(()) => Err(CliError::Incomplete {
            failed: unnamable,
            total,
        }),
        Err(CliError::Incomplete { failed, .. }) => Err(CliError::Incomplete {
            failed: failed + unnamable,
            total,
        }),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use poem::{
        Response, Route, Server,
        endpoint::make,
        listener::{Acceptor as _, Listener as _, TcpListener},
        post,
    };
    use secrecy::SecretString;
    use serde_json::json;

    use super::*;
    use crate::{
        session::{SessionStore, StoredSession},
        signed_in,
    };

    /// A server whose read links last `lifetime`, counting how many it gave.
    async fn serve(lifetime: SignedDuration) -> (Url, Arc<AtomicUsize>) {
        let given = Arc::new(AtomicUsize::new(0));
        let counter = given.clone();
        let links = make(move |_| {
            let counter = counter.clone();
            async move {
                let number = counter.fetch_add(1, Ordering::SeqCst);
                let body = json!({
                    "url": format!("https://acct.blob.core.windows.net/speech-sme?sig={number}"),
                    "expires_at": Timestamp::now() + lifetime,
                });
                Response::builder()
                    .content_type("application/json")
                    .body(body.to_string())
            }
        });
        let acceptor = TcpListener::bind("127.0.0.1:0")
            .into_acceptor()
            .await
            .unwrap();
        let address = *acceptor.local_addr()[0].as_socket_addr().unwrap();
        let app = Route::new().at("/api/v1/stores/sme/links", post(links));
        tokio::spawn(Server::new_with_acceptor(acceptor).run(app));
        (Url::parse(&format!("http://{address}/")).unwrap(), given)
    }

    // [spec:blobby:req:cli.read-link/test]
    #[tokio::test]
    async fn read_links_are_renewed_before_they_run_out() {
        let sme = StoreName::parse("sme").unwrap();
        for (lifetime, expected) in [
            (SignedDuration::from_hours(1), 1),
            (SignedDuration::from_secs(30), 3),
        ] {
            let (server, given) = serve(lifetime).await;
            let dir = tempfile::tempdir().unwrap();
            let sessions = SessionStore::new(dir.path().to_owned());
            sessions
                .save(&StoredSession {
                    server,
                    token: SecretString::from("trapezia_session.v1.stored"),
                    login: "octocat".to_owned(),
                    expires_at: Timestamp::now() + SignedDuration::from_hours(1),
                })
                .unwrap();
            let signed_in = signed_in(&reqwest::Client::new(), &sessions, None).unwrap();
            let link = ReadLink::new(&signed_in, &sme);
            for _ in 0..3 {
                let url = link.url().await.unwrap();
                assert!(url.query().unwrap().starts_with("sig="));
            }
            assert_eq!(given.load(Ordering::SeqCst), expected, "{lifetime}");
        }
    }

    // [spec:blobby:req:cli.download/test]
    #[test]
    fn blob_paths_land_below_the_target() {
        let path = BlobPath::parse("takes/2026/čállin.wav").unwrap();
        assert_eq!(
            local_path(Path::new("data"), &path),
            Path::new("data")
                .join("takes")
                .join("2026")
                .join("čállin.wav")
        );
    }

    // [spec:blobby:req:cli.download/test]
    #[tokio::test]
    async fn existing_files_are_skipped_only_when_they_match() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("take.wav");
        let take = Blake3Hash::of_reader(&b"take"[..]).unwrap();
        assert!(!already_there(&file, Some(take)).await.unwrap());

        std::fs::write(&file, b"take").unwrap();
        assert!(already_there(&file, Some(take)).await.unwrap());
        let other = Blake3Hash::of_reader(&b"other"[..]).unwrap();
        for expected in [Some(other), None] {
            let conflict = already_there(&file, expected).await;
            assert!(
                matches!(&conflict, Err(FetchError::Conflict(at)) if at == &file),
                "{conflict:?}"
            );
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"take");
    }
}
