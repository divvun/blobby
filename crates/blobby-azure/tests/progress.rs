use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use blobby_azure::Blobs;
use blobby_core::BlobPath;
use futures_util::StreamExt as _;
use poem::{
    Request, Response, Route, Server,
    endpoint::make,
    http::StatusCode,
    listener::{Acceptor as _, Listener as _, TcpListener},
    put,
};
use url::Url;

const SIZE: usize = 8 * 1024 * 1024;

/// A blob store that reads what it is sent slowly, as a distant one would, and says how many
/// bytes it read.
async fn slow_store() -> (Url, Arc<Mutex<usize>>) {
    let read = Arc::new(Mutex::new(0));
    let counted = read.clone();
    let blob = make(move |mut request: Request| {
        let counted = counted.clone();
        async move {
            let mut body = request.take_body().into_bytes_stream();
            while let Some(chunk) = body.next().await {
                *counted.lock().unwrap() += chunk.unwrap().len();
                tokio::time::sleep(Duration::from_millis(4)).await;
            }
            Response::builder().status(StatusCode::CREATED).finish()
        }
    });
    let acceptor = TcpListener::bind("127.0.0.1:0")
        .into_acceptor()
        .await
        .unwrap();
    let address = *acceptor.local_addr()[0].as_socket_addr().unwrap();
    let app = Route::new().at("/store/take.wav", put(blob));
    tokio::spawn(Server::new_with_acceptor(acceptor).run(app));
    let link = Url::parse(&format!("http://{address}/store/take.wav?sig=x")).unwrap();
    (link, read)
}

// [spec:blobby:req:storage.blobs.progress+1/test]
#[tokio::test(flavor = "multi_thread")]
async fn progress_moves_while_a_request_is_sent() {
    let (link, read) = slow_store().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("take.wav");
    std::fs::write(&file, vec![1_u8; SIZE]).unwrap();

    let reports = Arc::new(Mutex::new(Vec::new()));
    let seen = reports.clone();
    let started = Instant::now();
    Blobs::default()
        .with_block_size(2 * SIZE)
        .with_progress(Arc::new(move |bytes| {
            seen.lock().unwrap().push((started.elapsed(), bytes))
        }))
        .upload_file(&link, &BlobPath::parse("take.wav").unwrap(), &file)
        .await
        .unwrap();
    let took = started.elapsed();

    assert_eq!(*read.lock().unwrap(), SIZE);
    let reports = reports.lock().unwrap().clone();
    assert_eq!(
        reports.iter().map(|(_, bytes)| bytes).sum::<u64>(),
        SIZE as u64
    );
    let late = reports.iter().filter(|(at, _)| *at > took / 2).count();
    assert!(
        late > 0,
        "progress kept coming during a {took:?} request: {:?}",
        reports.iter().map(|(at, _)| at).collect::<Vec<_>>()
    );
}
