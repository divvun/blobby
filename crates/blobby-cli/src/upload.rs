//! Putting local files into a store, each under a path worked out before anything is sent.

use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

use blobby_azure::{BlobError, Blobs, UploadLink};
use blobby_core::{
    BlobPath, StoreName,
    api::{ErrorCode, LinkResponse},
};
use futures_util::{StreamExt as _, stream};
use jiff::Timestamp;
use tokio::sync::Mutex;
use url::Url;

use crate::{
    CliError, SignedIn,
    client::ClientError,
    report::Report,
    transfer::{LINK_MARGIN, ReadLink, Tally, hash_of},
};

const UPLOADS_IN_FLIGHT: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub local: PathBuf,
    pub path: BlobPath,
    pub size: u64,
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
            let size = entry.metadata().map_err(unreadable(&local))?.len();
            plan.push(Planned { local, path, size });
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
        let metadata = fs::metadata(&local).map_err(unreadable(named))?;
        if metadata.is_dir() {
            walk(&local, root, folder, &mut files, &mut skipped)?;
        } else {
            let path = blob_path(root, &local, folder)?;
            let size = metadata.len();
            files.push(Planned { local, path, size });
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

#[derive(Debug)]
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

/// The upload link for one path, replaced before it runs out.
// [spec:blobby:req:cli.upload.renew]
struct UploadLinks<'a> {
    signed_in: &'a SignedIn,
    store: &'a StoreName,
    path: &'a BlobPath,
    current: Mutex<LinkResponse>,
}

// [spec:blobby:req:cli.upload.renew]
impl UploadLink for UploadLinks<'_> {
    async fn url(&self) -> Result<Url, BlobError> {
        let mut current = self.current.lock().await;
        if current.expires_at <= Timestamp::now() + LINK_MARGIN {
            *current = self
                .signed_in
                .client
                .upload_link(self.store, self.path)
                .await
                .map_err(|error| match error.code() {
                    Some(ErrorCode::Conflict) => BlobError::Exists(self.path.clone()),
                    _ => BlobError::Link(Box::new(error)),
                })?;
        }
        Ok(current.url.clone())
    }
}

/// Whether the file stored at `file.path` is the local file: it is read only when the stored
/// file has a hash to compare with.
// [spec:blobby:req:cli.upload.send+1]
async fn compare(blobs: &Blobs, link: &ReadLink<'_>, file: &Planned) -> Result<Sent, SendError> {
    let stored = blobs.properties(&link.url().await?, &file.path).await?;
    let Some(stored) = stored.and_then(|stored| stored.blake3) else {
        return Err(SendError::Conflict);
    };
    if stored == hash_of(&file.local).await? {
        Ok(Sent::AlreadyThere)
    } else {
        Err(SendError::Conflict)
    }
}

// [spec:blobby:req:cli.upload.send+1]
async fn send(
    signed_in: &SignedIn,
    store: &StoreName,
    blobs: &Blobs,
    link: &ReadLink<'_>,
    file: &Planned,
) -> Result<Sent, SendError> {
    let upload = match signed_in.client.upload_link(store, &file.path).await {
        Ok(upload) => upload,
        Err(error) if error.code() == Some(ErrorCode::Conflict) => {
            return compare(blobs, link, file).await;
        }
        Err(error) => return Err(error.into()),
    };
    let links = UploadLinks {
        signed_in,
        store,
        path: &file.path,
        current: Mutex::new(upload),
    };
    match blobs.upload_file(&links, &file.path, &file.local).await {
        Ok(_) => Ok(Sent::Uploaded),
        Err(BlobError::Exists(_)) => compare(blobs, link, file).await,
        Err(error) => Err(error.into()),
    }
}

/// Server answers that no other file would escape.
// [spec:blobby:req:cli.upload.send+1]
fn stops_everything(error: &ClientError) -> bool {
    matches!(
        error.code(),
        Some(ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound)
    )
}

fn skipped_line(local: &Path) -> String {
    format!(
        "Skipped {}, which is hidden or not a regular file",
        local.display()
    )
}

/// Prints where each file would go, on `out`, and uploads nothing.
// [spec:blobby:req:cli.upload.dry-run]
pub fn dry_run(
    locals: &[PathBuf],
    folder: Option<&BlobPath>,
    out: &mut impl Write,
    report: &mut Report<impl Write>,
) -> Result<(), CliError> {
    let Plan { files, skipped } = plan(locals, folder)?;
    for local in &skipped {
        report.note(skipped_line(local))?;
    }
    for file in &files {
        writeln!(out, "{} -> {}", file.local.display(), file.path)?;
    }
    out.flush()?;
    let bytes: u64 = files.iter().map(|file| file.size).sum();
    let count = match files.len() {
        1 => "1 file".to_owned(),
        count => format!("{count} files"),
    };
    report.finish(format!(
        "Would upload {count}, {bytes} bytes; nothing was sent"
    ))?;
    Ok(())
}

// [spec:blobby:req:cli.upload.plan]
// [spec:blobby:req:cli.upload.send+1]
// [spec:blobby:req:cli.progress+2]
pub async fn upload(
    signed_in: &SignedIn,
    store: &StoreName,
    locals: &[PathBuf],
    folder: Option<&BlobPath>,
    report: &mut Report<impl Write>,
) -> Result<(), CliError> {
    let Plan { files, skipped } = plan(locals, folder)?;
    report.start(files.len(), files.iter().map(|file| file.size).sum());
    for local in &skipped {
        report.note(skipped_line(local))?;
    }
    let blobs = match report.progress() {
        Some(progress) => Blobs::default().with_progress(progress),
        None => Blobs::default(),
    };
    let link = ReadLink::new(signed_in, store);
    let mut tally = Tally::default();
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
        let (local, path) = (file.local.display(), &file.path);
        match result {
            Ok(Sent::Uploaded) => {
                tally.moved += 1;
                report.moved(format!("Uploaded {local} as {path}"))?;
            }
            Ok(Sent::AlreadyThere) => {
                tally.already += 1;
                report.skipped(format!("Skipped {path}, already uploaded"), file.size)?;
            }
            Err(SendError::Server(error)) if stops_everything(&error) => {
                return Err(error.into());
            }
            Err(error) => {
                tally.failed += 1;
                report.failed(format!("Could not upload {local} as {path}: {error}"))?;
            }
        }
    }
    tally.conclude(report, "uploaded")
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use jiff::SignedDuration;
    use poem::{
        Request, Response, Route, Server,
        endpoint::make,
        http::StatusCode,
        listener::{Acceptor as _, Listener as _, TcpListener},
        post,
    };
    use secrecy::SecretString;
    use serde_json::json;

    use super::*;
    use crate::session::{SessionStore, StoredSession};

    /// A blob request's `comp`, its `Content-Length`, and whether its body was chunked.
    type BodyShape = (Option<String>, Option<String>, bool);

    /// A blobby server and a blob store in one: upload links last `lifetime`, the server refuses
    /// them as taken from the `taken_from`th on, and every blob request is recorded.
    struct Fake {
        lifetime: SignedDuration,
        taken_from: usize,
        links: AtomicUsize,
        requests: std::sync::Mutex<Vec<(String, Option<String>, String)>>,
        lengths: std::sync::Mutex<Vec<BodyShape>>,
    }

    async fn serve(fake: Fake) -> (Url, Arc<Fake>) {
        let fake = Arc::new(fake);
        let acceptor = TcpListener::bind("127.0.0.1:0")
            .into_acceptor()
            .await
            .unwrap();
        let address = *acceptor.local_addr()[0].as_socket_addr().unwrap();
        let base = Url::parse(&format!("http://{address}/")).unwrap();
        let (f, blob_base) = (fake.clone(), base.clone());
        let uploads = make(move |_| {
            let (fake, base) = (f.clone(), blob_base.clone());
            async move {
                let number = fake.links.fetch_add(1, Ordering::SeqCst);
                if number + 1 >= fake.taken_from {
                    let body = json!({ "code": "conflict", "message": "taken" });
                    return Response::builder()
                        .status(StatusCode::CONFLICT)
                        .content_type("application/json")
                        .body(body.to_string());
                }
                let body = json!({
                    "url": base.join(&format!("blob/take.wav?sig={number}")).unwrap(),
                    "expires_at": Timestamp::now() + fake.lifetime,
                });
                Response::builder()
                    .content_type("application/json")
                    .body(body.to_string())
            }
        });
        let read_base = base.clone();
        let links = make(move |_| {
            let base = read_base.clone();
            async move {
                let body = json!({
                    "url": base.join("blob?sig=read").unwrap(),
                    "expires_at": Timestamp::now() + SignedDuration::from_hours(1),
                });
                Response::builder()
                    .content_type("application/json")
                    .body(body.to_string())
            }
        });
        let f = fake.clone();
        let blob = make(move |request: Request| {
            let fake = f.clone();
            async move {
                let query: std::collections::HashMap<String, String> =
                    url::form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes())
                        .into_owned()
                        .collect();
                fake.requests.lock().unwrap().push((
                    request.method().to_string(),
                    query.get("comp").cloned(),
                    query["sig"].clone(),
                ));
                let headers = request.headers();
                fake.lengths.lock().unwrap().push((
                    query.get("comp").cloned(),
                    headers
                        .get("content-length")
                        .map(|length| length.to_str().unwrap().to_owned()),
                    headers.contains_key("transfer-encoding"),
                ));
                match request.method().as_str() {
                    "PUT" => Response::builder().status(StatusCode::CREATED).finish(),
                    _ => Response::builder().status(StatusCode::NOT_FOUND).finish(),
                }
            }
        });
        let app = Route::new()
            .at("/api/v1/stores/sme/uploads", post(uploads))
            .at("/api/v1/stores/sme/links", post(links))
            .at("/blob/take.wav", blob);
        tokio::spawn(Server::new_with_acceptor(acceptor).run(app));
        (base, fake)
    }

    /// Sends a ten-byte file in four-byte blocks through `fake`.
    async fn send_through(fake: Fake) -> (Result<Sent, SendError>, Arc<Fake>) {
        let (server, fake) = serve(fake).await;
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionStore::new(dir.path().join("config"));
        sessions
            .save(&StoredSession {
                server,
                token: SecretString::from("trapezia_session.v1.stored"),
                login: "octocat".to_owned(),
                expires_at: Timestamp::now() + SignedDuration::from_hours(1),
            })
            .unwrap();
        let signed_in = crate::signed_in(&reqwest::Client::new(), &sessions, None).unwrap();
        let local = dir.path().join("take.wav");
        fs::write(&local, b"0123456789").unwrap();
        let file = Planned {
            local,
            path: BlobPath::parse("take.wav").unwrap(),
            size: 10,
        };
        let sme = StoreName::parse("sme").unwrap();
        let blobs = Blobs::default()
            .with_block_size(4)
            .with_progress(Arc::new(|_| {}));
        let link = ReadLink::new(&signed_in, &sme);
        let sent = send(&signed_in, &sme, &blobs, &link, &file).await;
        (sent, fake)
    }

    fn fake(lifetime: SignedDuration, taken_from: usize) -> Fake {
        Fake {
            lifetime,
            taken_from,
            links: AtomicUsize::new(0),
            requests: Default::default(),
            lengths: Default::default(),
        }
    }

    // [spec:blobby:req:cli.upload.renew/test]
    #[tokio::test]
    async fn upload_links_are_renewed_before_they_run_out() {
        let (sent, lasting) = send_through(fake(SignedDuration::from_hours(1), usize::MAX)).await;
        assert!(matches!(sent, Ok(Sent::Uploaded)));
        assert_eq!(lasting.links.load(Ordering::SeqCst), 1);
        let requests = lasting.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 4, "three blocks and the commit");
        assert!(requests.iter().all(|(_, _, sig)| sig == "0"));
        let lengths = lasting.lengths.lock().unwrap().clone();
        assert!(
            lengths.iter().all(|(_, _, chunked)| !chunked),
            "{lengths:?}"
        );
        let mut blocks: Vec<&str> = lengths
            .iter()
            .filter(|(comp, ..)| comp.as_deref() == Some("block"))
            .map(|(_, length, _)| length.as_deref().unwrap())
            .collect();
        blocks.sort();
        assert_eq!(blocks, ["2", "4", "4"], "pieces keep each block's length");

        let (sent, short) = send_through(fake(SignedDuration::from_secs(30), usize::MAX)).await;
        assert!(matches!(sent, Ok(Sent::Uploaded)));
        assert_eq!(short.links.load(Ordering::SeqCst), 5);
        let mut signatures: Vec<String> = short
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|(_, _, sig)| sig.clone())
            .collect();
        signatures.sort();
        assert_eq!(signatures, ["1", "2", "3", "4"]);
        let last = short.requests.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last.1.as_deref(), Some("blocklist"));

        let (sent, taken) = send_through(fake(SignedDuration::from_secs(30), 3)).await;
        assert!(matches!(sent, Err(SendError::Conflict)), "{sent:?}");
        let requests = taken.requests.lock().unwrap().clone();
        assert_eq!(
            requests.last().unwrap().0,
            "HEAD",
            "the stored file is compared"
        );
        assert!(
            requests
                .iter()
                .all(|(_, comp, _)| comp.as_deref() != Some("blocklist"))
        );
    }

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

    // [spec:blobby:req:cli.upload.dry-run/test]
    #[test]
    fn dry_runs_print_the_plan_and_send_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        tree(
            &root,
            &["takes/a.wav", "takes/.DS_Store", "takes/sub/b.wav"],
        );
        let mut out = Vec::new();
        let mut report = Report::new(Vec::new(), false);
        let folder = BlobPath::parse("2026").unwrap();
        dry_run(&[root.join("takes")], Some(&folder), &mut out, &mut report).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!(
                "{} -> 2026/takes/a.wav\n{} -> 2026/takes/sub/b.wav\n",
                root.join("takes/a.wav").display(),
                root.join("takes/sub/b.wav").display()
            )
        );
        let notes = String::from_utf8(report.into_lines()).unwrap();
        assert!(notes.contains(".DS_Store, which is hidden"), "{notes}");
        let bytes = "takes/a.wav".len() + "takes/sub/b.wav".len();
        assert!(notes.ends_with(&format!(
            "Would upload 2 files, {bytes} bytes; nothing was sent\n"
        )));

        let shared = dry_run(
            &[root.join("takes/a.wav"), root.join("takes/a.wav")],
            None,
            &mut Vec::new(),
            &mut Report::new(Vec::new(), false),
        );
        assert!(matches!(shared, Err(CliError::SamePath { .. })));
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
