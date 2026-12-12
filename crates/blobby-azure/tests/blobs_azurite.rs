use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use blobby_azure::{Access, Account, BlobError, Blobs, ContainerName, StoreLink, UploadLink};
use blobby_core::{Blake3Hash, BlobPath};
use jiff::{SignedDuration, Timestamp};
use reqwest::{Client, StatusCode};
use url::Url;

const AZURITE_ACCOUNT: &str = "devstoreaccount1";
const AZURITE_KEY: &str =
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

struct Store {
    account: Account,
    container: ContainerName,
    read: Url,
    delete: Url,
}

impl Store {
    fn upload(&self, path: &BlobPath) -> Url {
        self.account
            .upload_link(
                &self.container,
                path,
                Timestamp::now() + SignedDuration::from_mins(10),
            )
            .unwrap()
            .url()
            .clone()
    }
}

async fn store() -> Store {
    let endpoint = std::env::var("AZURITE_BLOB_URL").expect("AZURITE_BLOB_URL must be set");
    let account = Account::new(
        AZURITE_ACCOUNT,
        AZURITE_KEY,
        Some(Url::parse(&endpoint).unwrap()),
    )
    .unwrap();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let container = ContainerName::parse(&format!(
        "blobs-{}-{}",
        Timestamp::now().as_nanosecond(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .unwrap();
    let created = Client::new()
        .put(account.container_creation_link(&container))
        .header("x-ms-version", "2021-08-06")
        .header("content-length", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let link = |access| -> StoreLink {
        account
            .container_link(
                &container,
                access,
                Timestamp::now() + SignedDuration::from_mins(10),
            )
            .unwrap()
    };
    let read = link(Access::Read).url().clone();
    let delete = link(Access::Delete).url().clone();
    Store {
        account,
        container,
        read,
        delete,
    }
}

fn file(dir: &Path, name: &str, contents: &[u8]) -> (std::path::PathBuf, Blake3Hash) {
    let path = dir.join(name);
    std::fs::write(&path, contents).unwrap();
    (path, Blake3Hash::of_reader(contents).unwrap())
}

fn path(text: &str) -> BlobPath {
    BlobPath::parse(text).unwrap()
}

// [spec:blobby:req:storage.blobs.upload+1/test]
// [spec:blobby:req:storage.blobs.download/test]
// [spec:blobby:req:storage.blobs.addressing/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn uploads_round_trip_and_are_never_overwritten() {
    let store = store().await;
    let dir = tempfile::tempdir().unwrap();
    let blobs = Blobs::default().with_block_size(1024);

    let (small, small_hash) = file(dir.path(), "small.wav", b"small take");
    let sent = blobs
        .upload_file(
            &store.upload(&path("takes/čállin.wav")),
            &path("takes/čállin.wav"),
            &small,
        )
        .await
        .unwrap();
    assert_eq!(sent, small_hash, "one request");
    let large: Vec<u8> = (0..5000_u32).map(|i| (i % 251) as u8).collect();
    let (large_file, large_hash) = file(dir.path(), "large.flac", &large);
    let sent = blobs
        .upload_file(
            &store.upload(&path("takes/large.flac")),
            &path("takes/large.flac"),
            &large_file,
        )
        .await
        .unwrap();
    assert_eq!(sent, large_hash, "blocks");

    let mut received = Vec::new();
    let download = blobs
        .download(&store.read, &path("takes/large.flac"), &mut received)
        .await
        .unwrap();
    assert_eq!(received, large);
    assert_eq!(download.size, 5000);
    assert_eq!(download.blake3, large_hash);
    assert!(download.verified);

    let properties = blobs
        .properties(&store.read, &path("takes/čállin.wav"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(properties.size, 10);
    assert_eq!(properties.blake3, Some(small_hash));

    let (other, _) = file(dir.path(), "other.wav", b"different take");
    assert!(matches!(
        blobs
            .upload_file(
                &store.upload(&path("takes/čállin.wav")),
                &path("takes/čállin.wav"),
                &other
            )
            .await,
        Err(BlobError::Exists(_))
    ));
    let bigger: Vec<u8> = vec![7; 3000];
    let (bigger_file, _) = file(dir.path(), "bigger.flac", &bigger);
    assert!(matches!(
        blobs
            .upload_file(
                &store.upload(&path("takes/large.flac")),
                &path("takes/large.flac"),
                &bigger_file
            )
            .await,
        Err(BlobError::Exists(_))
    ));
    let mut unchanged = Vec::new();
    blobs
        .download(&store.read, &path("takes/large.flac"), &mut unchanged)
        .await
        .unwrap();
    assert_eq!(
        unchanged, large,
        "committing blocks over an existing blob is refused"
    );
    let mut still = Vec::new();
    blobs
        .download(&store.read, &path("takes/čállin.wav"), &mut still)
        .await
        .unwrap();
    assert_eq!(still, b"small take", "the existing file is untouched");
}

// [spec:blobby:req:storage.blobs.download/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn downloads_catch_contents_that_mismatch_their_hash() {
    let store = store().await;
    let client = Client::new();
    let put = |name: &str, metadata: Option<&str>| {
        let url = store.upload(&path(name));
        let mut request = client
            .put(url)
            .header("x-ms-version", "2021-08-06")
            .header("x-ms-blob-type", "BlockBlob")
            .body("tampered");
        if let Some(hash) = metadata {
            request = request.header("x-ms-meta-blake3", hash);
        }
        request.send()
    };
    let recorded = Blake3Hash::of_reader(&b"original"[..]).unwrap().to_string();
    assert_eq!(
        put("tampered.wav", Some(&recorded)).await.unwrap().status(),
        StatusCode::CREATED
    );
    assert_eq!(
        put("unrecorded.wav", None).await.unwrap().status(),
        StatusCode::CREATED
    );

    let blobs = Blobs::default();
    assert!(matches!(
        blobs
            .download(&store.read, &path("tampered.wav"), &mut Vec::new())
            .await,
        Err(BlobError::HashMismatch { .. })
    ));
    let unrecorded = blobs
        .download(&store.read, &path("unrecorded.wav"), &mut Vec::new())
        .await
        .unwrap();
    assert!(!unrecorded.verified);
    assert!(matches!(
        blobs
            .download(&store.read, &path("missing.wav"), &mut Vec::new())
            .await,
        Err(BlobError::NotFound(_))
    ));
}

// [spec:blobby:req:storage.blobs.list/test]
// [spec:blobby:req:storage.blobs.list-level/test]
// [spec:blobby:req:storage.blobs.delete/test]
// [spec:blobby:def:storage.blobs+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn listings_follow_pages_and_prefixes_and_deletes_remove() {
    let store = store().await;
    let dir = tempfile::tempdir().unwrap();
    let blobs = Blobs::default().with_page_size(2);
    let mut names = Vec::new();
    for index in 0..5 {
        let name = format!("speaker-{index}/take.wav");
        let (local, _) = file(
            dir.path(),
            &format!("{index}.wav"),
            format!("take {index}").as_bytes(),
        );
        blobs
            .upload_file(&store.upload(&path(&name)), &path(&name), &local)
            .await
            .unwrap();
        names.push(name);
    }
    let (notes, _) = file(dir.path(), "notes.txt", b"notes");
    blobs
        .upload_file(
            &store.upload(&path("notes.txt")),
            &path("notes.txt"),
            &notes,
        )
        .await
        .unwrap();

    let all = blobs.list(&store.read, None).await.unwrap();
    assert_eq!(all.len(), 6);
    let speakers = blobs.list(&store.read, Some("speaker-")).await.unwrap();
    assert_eq!(
        speakers
            .iter()
            .map(|blob| blob.name.clone())
            .collect::<Vec<_>>(),
        names
    );
    assert!(
        speakers
            .iter()
            .all(|blob| blob.blake3.is_some() && blob.size == 6)
    );

    let (mut prefixes, mut top) = (Vec::new(), Vec::new());
    let mut marker = None;
    loop {
        let level = blobs
            .list_level(&store.read, "", marker.as_deref())
            .await
            .unwrap();
        assert!(level.prefixes.len() + level.blobs.len() <= 2);
        prefixes.extend(level.prefixes);
        top.extend(level.blobs.into_iter().map(|blob| blob.name));
        match level.next_marker {
            Some(next) => marker = Some(next),
            None => break,
        }
    }
    let speaker_dirs: Vec<String> = (0..5).map(|index| format!("speaker-{index}/")).collect();
    assert_eq!(prefixes, speaker_dirs);
    assert_eq!(top, ["notes.txt"]);
    let below = blobs
        .list_level(&store.read, "speaker-1/", None)
        .await
        .unwrap();
    assert_eq!(below.blobs.len(), 1);
    assert_eq!(below.blobs[0].name, "speaker-1/take.wav");
    assert!(below.blobs[0].blake3.is_some());
    assert!(below.prefixes.is_empty());

    assert!(
        blobs
            .delete(&store.delete, &path("notes.txt"))
            .await
            .unwrap()
    );
    assert!(
        !blobs
            .delete(&store.delete, &path("notes.txt"))
            .await
            .unwrap()
    );
    assert!(matches!(
        blobs.delete(&store.read, &path(&names[0])).await,
        Err(BlobError::Refused { status: 403, .. })
    ));
    assert_eq!(blobs.list(&store.read, None).await.unwrap().len(), 5);
}

/// Signs a fresh upload link, a minute longer each time, for every request, and fails from the
/// `fail_from`th request on.
struct FreshLinks<'a> {
    store: &'a Store,
    path: BlobPath,
    given: std::sync::Mutex<Vec<String>>,
    fail_from: usize,
}

impl UploadLink for FreshLinks<'_> {
    async fn url(&self) -> Result<Url, BlobError> {
        let mut given = self.given.lock().unwrap();
        if given.len() + 1 >= self.fail_from {
            return Err(BlobError::Link("the server went away".into()));
        }
        let minutes = 10 + given.len() as i64;
        let link = self
            .store
            .account
            .upload_link(
                &self.store.container,
                &self.path,
                Timestamp::now() + SignedDuration::from_mins(minutes),
            )
            .unwrap();
        let signature = link
            .url()
            .query_pairs()
            .find(|(key, _)| key == "sig")
            .unwrap()
            .1
            .into_owned();
        given.push(signature);
        Ok(link.url().clone())
    }
}

// [spec:blobby:req:storage.blobs.upload-renewal/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn uploads_ask_for_a_link_before_each_request() {
    let store = store().await;
    let dir = tempfile::tempdir().unwrap();
    let blobs = Blobs::default().with_block_size(1024);
    let contents: Vec<u8> = (0..5000_u32).map(|i| (i % 241) as u8).collect();
    let (local, _) = file(dir.path(), "long.wav", &contents);

    let links = FreshLinks {
        store: &store,
        path: path("takes/long.wav"),
        given: Default::default(),
        fail_from: usize::MAX,
    };
    blobs
        .upload_file(&links, &links.path, &local)
        .await
        .unwrap();
    let given = links.given.into_inner().unwrap();
    assert_eq!(given.len(), 6, "five blocks and the commit");
    let distinct: std::collections::HashSet<&String> = given.iter().collect();
    assert_eq!(distinct.len(), 6, "each request used the link it was given");
    let mut received = Vec::new();
    let arrived = blobs
        .download(&store.read, &path("takes/long.wav"), &mut received)
        .await
        .unwrap();
    assert_eq!(received, contents);
    assert!(arrived.verified);

    let failing = FreshLinks {
        store: &store,
        path: path("takes/failed.wav"),
        given: Default::default(),
        fail_from: 3,
    };
    let failed = blobs.upload_file(&failing, &failing.path, &local).await;
    assert!(matches!(failed, Err(BlobError::Link(_))), "{failed:?}");
    assert!(
        blobs
            .properties(&store.read, &path("takes/failed.wav"))
            .await
            .unwrap()
            .is_none(),
        "nothing is committed"
    );
}

// [spec:blobby:req:storage.blobs.progress+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn progress_counts_every_byte_moved() {
    let store = store().await;
    let dir = tempfile::tempdir().unwrap();
    let reports = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = reports.clone();
    let blobs = Blobs::default()
        .with_block_size(1024)
        .with_progress(std::sync::Arc::new(move |bytes| {
            seen.lock().unwrap().push(bytes)
        }));
    let contents: Vec<u8> = (0..5000_u32).map(|i| (i % 239) as u8).collect();
    let (local, _) = file(dir.path(), "counted.wav", &contents);
    let (small, _) = file(dir.path(), "small.wav", b"small");

    blobs
        .upload_file(
            &store.upload(&path("counted.wav")),
            &path("counted.wav"),
            &local,
        )
        .await
        .unwrap();
    let mut sent = reports.lock().unwrap().clone();
    sent.sort();
    assert_eq!(sent, [904, 1024, 1024, 1024, 1024]);
    blobs
        .upload_file(
            &store.upload(&path("small.wav")),
            &path("small.wav"),
            &small,
        )
        .await
        .unwrap();
    assert_eq!(reports.lock().unwrap().last(), Some(&5));

    reports.lock().unwrap().clear();
    blobs
        .download(&store.read, &path("counted.wav"), &mut Vec::new())
        .await
        .unwrap();
    assert_eq!(reports.lock().unwrap().iter().sum::<u64>(), 5000);

    let large: Vec<u8> = (0..700_000_u32).map(|i| (i % 233) as u8).collect();
    let (local, _) = file(dir.path(), "large.wav", &large);
    for (name, block_size) in [("one-request.wav", 1 << 20), ("blocks.wav", 300_000)] {
        reports.lock().unwrap().clear();
        let seen = reports.clone();
        Blobs::default()
            .with_block_size(block_size)
            .with_progress(std::sync::Arc::new(move |bytes| {
                seen.lock().unwrap().push(bytes)
            }))
            .upload_file(&store.upload(&path(name)), &path(name), &local)
            .await
            .unwrap();
        let sent = reports.lock().unwrap().clone();
        assert_eq!(sent.iter().sum::<u64>(), 700_000, "{name}");
        assert!(sent.len() >= 11, "{name} moved in pieces: {sent:?}");
        assert!(sent.iter().all(|piece| *piece <= 64 * 1024), "{name}");
        let mut received = Vec::new();
        blobs
            .download(&store.read, &path(name), &mut received)
            .await
            .unwrap();
        assert_eq!(received, large, "{name} arrived whole");
    }
}

// [spec:blobby:req:storage.blobs.containers/test]
// [spec:blobby:req:storage.blobs.create-container/test]
// [spec:blobby:req:storage.blobs.delete-container/test]
// [spec:blobby:req:storage.sas.container-listing/test]
// [spec:blobby:req:storage.sas.container-deletion/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn containers_are_listed_and_created_and_deleted_once() {
    let store = store().await;
    let blobs = Blobs::default().with_page_size(1);
    let listing = store.account.container_listing_link();
    let names = blobs.containers(&listing).await.unwrap();
    assert!(names.len() > 1, "listed only {names:?}");
    assert!(names.contains(&store.container.as_str().to_owned()));

    let creation = store.account.container_creation_link(&store.container);
    assert!(!blobs.create_container(&creation).await.unwrap());

    let deletion = store.account.container_deletion_link(&store.container);
    assert!(blobs.delete_container(&deletion).await.unwrap());
    assert!(!blobs.delete_container(&deletion).await.unwrap());
    let names = blobs.containers(&listing).await.unwrap();
    assert!(!names.contains(&store.container.as_str().to_owned()));

    let fresh = ContainerName::parse(&format!("{}-new", store.container.as_str())).unwrap();
    let creation = store.account.container_creation_link(&fresh);
    assert!(blobs.create_container(&creation).await.unwrap());
    assert!(!blobs.create_container(&creation).await.unwrap());
    assert!(
        blobs
            .containers(&listing)
            .await
            .unwrap()
            .contains(&fresh.as_str().to_owned())
    );
}
