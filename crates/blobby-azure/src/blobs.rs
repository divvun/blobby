use std::{io, path::Path, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use blobby_core::{Blake3Hash, BlobPath};
use bytes::Bytes;
use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use quick_xml::{Reader, escape::resolve_predefined_entity, events::Event};
use reqwest::{Body, Client, RequestBuilder, Response, StatusCode};
use tokio::io::{AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use url::Url;

const VERSION: &str = "2021-08-06";
const DEFAULT_BLOCK_SIZE: usize = 8 * 1024 * 1024;
const MAX_BLOCKS: u64 = 50_000;
const BLOCKS_IN_FLIGHT: usize = 4;
const HASH_HEADER: &str = "x-ms-meta-blake3";
const PROGRESS_PIECE: usize = 64 * 1024;

// [spec:blobby:def:storage.blobs+1]
#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error("could not reach storage: {0}")]
    Request(reqwest::Error),
    #[error("storage answered {status} when {operation}")]
    Refused { status: u16, operation: String },
    #[error("{0} already exists, and is never overwritten")]
    Exists(BlobPath),
    #[error("{0} is not stored")]
    NotFound(BlobPath),
    #[error("{path} arrived with BLAKE3 {actual}, but was stored as {expected}")]
    HashMismatch {
        path: BlobPath,
        expected: Blake3Hash,
        actual: Blake3Hash,
    },
    #[error("a file of {0} bytes needs more than 50,000 blocks")]
    TooLarge(u64),
    #[error("storage sent a listing that could not be read")]
    Listing,
    #[error("could not get an upload link: {0}")]
    Link(Box<dyn std::error::Error + Send + Sync>),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Drops the URL, whose query holds the link's signature.
// [spec:blobby:def:storage.blobs+1]
impl From<reqwest::Error> for BlobError {
    fn from(error: reqwest::Error) -> Self {
        BlobError::Request(error.without_url())
    }
}

// [spec:blobby:def:storage.blobs+1]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobInfo {
    pub name: String,
    pub size: u64,
    pub blake3: Option<Blake3Hash>,
}

/// One page of what lies directly below a prefix: blobs, deeper prefixes, and where the next
/// page starts.
// [spec:blobby:req:storage.blobs.list-level]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Level {
    pub blobs: Vec<BlobInfo>,
    pub prefixes: Vec<String>,
    pub next_marker: Option<String>,
}

/// What `Blobs::download` received: `verified` says the blob's metadata confirmed the hash.
// [spec:blobby:def:storage.blobs+1]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Download {
    pub size: u64,
    pub blake3: Blake3Hash,
    pub verified: bool,
}

// [spec:blobby:req:storage.blobs.addressing]
fn blob_url(link: &Url, path: &BlobPath) -> Url {
    let mut url = link.clone();
    url.path_segments_mut()
        .expect("a container link has a path")
        .pop_if_empty()
        .extend(path.segments());
    url
}

/// Where `Blobs::upload_file` gets the upload link for each request it makes, so a caller can
/// replace one that is running out in the middle of a file.
// [spec:blobby:req:storage.blobs.upload-renewal]
pub trait UploadLink: Sync {
    fn url(&self) -> impl Future<Output = Result<Url, BlobError>> + Send;
}

// [spec:blobby:req:storage.blobs.upload-renewal]
impl UploadLink for Url {
    async fn url(&self) -> Result<Url, BlobError> {
        Ok(self.clone())
    }
}

// [spec:blobby:req:storage.blobs.content-type]
pub fn content_type(path: &BlobPath) -> &'static str {
    let extension = path
        .as_str()
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("wav") => "audio/wav",
        Some("flac") => "audio/flac",
        Some("mp3") => "audio/mpeg",
        Some("ogg" | "opus") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("txt") => "text/plain; charset=utf-8",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

// [spec:blobby:req:storage.blobs.upload+1]
fn block_id(index: u64) -> String {
    STANDARD.encode(format!("{index:08}"))
}

// [spec:blobby:req:storage.blobs.upload+1]
fn block_list(blocks: u64) -> String {
    let mut body = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><BlockList>");
    for index in 0..blocks {
        body.push_str("<Latest>");
        body.push_str(&block_id(index));
        body.push_str("</Latest>");
    }
    body.push_str("</BlockList>");
    body
}

/// An element of a listing opening, or closing with its parent and its text.
enum Xml<'a> {
    Open(&'a str),
    Close {
        parent: Option<&'a str>,
        element: &'a str,
        text: String,
    },
}

/// Reads `xml`, telling `on_event` each element that opens and closes, entities resolved.
fn walk_xml(
    xml: &str,
    mut on_event: impl FnMut(Xml<'_>) -> Result<(), BlobError>,
) -> Result<(), BlobError> {
    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    loop {
        match reader.read_event().map_err(|_| BlobError::Listing)? {
            Event::Start(element) => {
                on_event(Xml::Open(element.name().as_ref()))?;
                path.push(element.name().as_ref().to_owned());
                text.clear();
            }
            Event::Text(content) => {
                text.push_str(&content.xml10_content());
            }
            Event::GeneralRef(reference) => {
                let name = reference.xml10_content();
                if let Some(character) = reference
                    .resolve_char_ref()
                    .map_err(|_| BlobError::Listing)?
                {
                    text.push(character);
                } else {
                    text.push_str(resolve_predefined_entity(&name).ok_or(BlobError::Listing)?);
                }
            }
            Event::End(_) => {
                let element = path.pop().ok_or(BlobError::Listing)?;
                on_event(Xml::Close {
                    parent: path.last().map(String::as_str),
                    element: &element,
                    text: std::mem::take(&mut text),
                })?;
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

// [spec:blobby:req:storage.blobs.list]
// [spec:blobby:req:storage.blobs.list-level]
fn parse_listing(xml: &str) -> Result<Level, BlobError> {
    let mut level = Level::default();
    let mut current: Option<(String, Option<u64>, Option<Blake3Hash>)> = None;
    walk_xml(xml, |event| {
        let Xml::Close {
            parent,
            element,
            text,
        } = event
        else {
            if matches!(event, Xml::Open("Blob")) {
                current = Some((String::new(), None, None));
            }
            return Ok(());
        };
        match (parent, element, current.as_mut()) {
            (Some("Blob"), "Name", Some(blob)) => blob.0 = text,
            (Some("Properties"), "Content-Length", Some(blob)) => {
                blob.1 = Some(text.trim().parse().map_err(|_| BlobError::Listing)?);
            }
            (Some("Metadata"), "blake3", Some(blob)) => blob.2 = Blake3Hash::parse(&text).ok(),
            (_, "Blob", Some(_)) => {
                let (name, size, blake3) = current.take().expect("matched Some");
                level.blobs.push(BlobInfo {
                    name,
                    size: size.ok_or(BlobError::Listing)?,
                    blake3,
                });
            }
            (Some("BlobPrefix"), "Name", _) => level.prefixes.push(text),
            (Some("EnumerationResults"), "NextMarker", _) if !text.is_empty() => {
                level.next_marker = Some(text);
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(level)
}

/// One page of a container listing: the containers' names, and where the next page starts.
// [spec:blobby:req:storage.blobs.containers]
fn parse_containers(xml: &str) -> Result<(Vec<String>, Option<String>), BlobError> {
    let mut names = Vec::new();
    let mut next_marker = None;
    walk_xml(xml, |event| {
        if let Xml::Close {
            parent,
            element,
            text,
        } = event
        {
            match (parent, element) {
                (Some("Container"), "Name") => names.push(text),
                (Some("EnumerationResults"), "NextMarker") if !text.is_empty() => {
                    next_marker = Some(text);
                }
                _ => {}
            }
        }
        Ok(())
    })?;
    Ok((names, next_marker))
}

/// Told how many more bytes storage accepted or sent.
// [spec:blobby:req:storage.blobs.progress+1]
pub type Progress = Arc<dyn Fn(u64) + Send + Sync>;

// [spec:blobby:def:storage.blobs+1]
#[derive(Clone)]
pub struct Blobs {
    http: Client,
    block_size: usize,
    page_size: Option<u32>,
    progress: Option<Progress>,
}

impl Default for Blobs {
    fn default() -> Self {
        Self {
            http: Client::new(),
            block_size: DEFAULT_BLOCK_SIZE,
            page_size: None,
            progress: None,
        }
    }
}

fn refused(response: &Response, operation: String) -> BlobError {
    BlobError::Refused {
        status: response.status().as_u16(),
        operation,
    }
}

impl Blobs {
    /// Smaller blocks, so tests can cover multi-block uploads without large files.
    pub fn with_block_size(mut self, block_size: usize) -> Self {
        self.block_size = block_size.max(1);
        self
    }

    // [spec:blobby:req:storage.blobs.progress+1]
    pub fn with_progress(mut self, progress: Progress) -> Self {
        self.progress = Some(progress);
        self
    }

    // [spec:blobby:req:storage.blobs.progress+1]
    fn moved(&self, bytes: u64) {
        if let Some(progress) = &self.progress {
            progress(bytes);
        }
    }

    /// `request` sending `body`, counted piece by piece as it goes out when progress is wanted.
    // [spec:blobby:req:storage.blobs.progress+1]
    fn with_body(&self, request: RequestBuilder, body: Vec<u8>) -> RequestBuilder {
        let Some(progress) = self.progress.clone() else {
            return request.body(body);
        };
        let length = body.len();
        let body = Bytes::from(body);
        let pieces = (0..length).step_by(PROGRESS_PIECE).map(move |start| {
            let piece = body.slice(start..length.min(start + PROGRESS_PIECE));
            progress(piece.len() as u64);
            Ok::<_, io::Error>(piece)
        });
        request
            .header(reqwest::header::CONTENT_LENGTH, length)
            .body(Body::wrap_stream(stream::iter(pieces)))
    }

    /// Smaller listing pages, so tests can cover following `NextMarker`.
    pub fn with_page_size(mut self, page_size: u32) -> Self {
        self.page_size = Some(page_size);
        self
    }

    // [spec:blobby:req:storage.blobs.addressing]
    fn request(&self, method: reqwest::Method, url: Url) -> RequestBuilder {
        self.http
            .request(method, url)
            .header("x-ms-version", VERSION)
    }

    // [spec:blobby:req:storage.blobs.list]
    // [spec:blobby:req:storage.blobs.list-level]
    async fn list_page(
        &self,
        link: &Url,
        prefix: Option<&str>,
        delimited: bool,
        marker: Option<&str>,
    ) -> Result<Level, BlobError> {
        let mut url = link.clone();
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("restype", "container")
                .append_pair("comp", "list")
                .append_pair("include", "metadata");
            if delimited {
                query.append_pair("delimiter", "/");
            }
            if let Some(prefix) = prefix {
                query.append_pair("prefix", prefix);
            }
            if let Some(page_size) = self.page_size {
                query.append_pair("maxresults", &page_size.to_string());
            }
            if let Some(marker) = marker {
                query.append_pair("marker", marker);
            }
        }
        let response = self.request(reqwest::Method::GET, url).send().await?;
        if response.status() != StatusCode::OK {
            return Err(refused(&response, "listing the store".to_owned()));
        }
        parse_listing(&response.text().await?)
    }

    // [spec:blobby:req:storage.blobs.list]
    pub async fn list(&self, link: &Url, prefix: Option<&str>) -> Result<Vec<BlobInfo>, BlobError> {
        let mut blobs = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let page = self
                .list_page(link, prefix, false, marker.as_deref())
                .await?;
            blobs.extend(page.blobs);
            match page.next_marker {
                Some(next) => marker = Some(next),
                None => return Ok(blobs),
            }
        }
    }

    // [spec:blobby:req:storage.blobs.list-level]
    pub async fn list_level(
        &self,
        link: &Url,
        prefix: &str,
        marker: Option<&str>,
    ) -> Result<Level, BlobError> {
        let prefix = (!prefix.is_empty()).then_some(prefix);
        self.list_page(link, prefix, true, marker).await
    }

    /// The blob at `path`, or `None` when there is none.
    pub async fn properties(
        &self,
        link: &Url,
        path: &BlobPath,
    ) -> Result<Option<BlobInfo>, BlobError> {
        let response = self
            .request(reqwest::Method::HEAD, blob_url(link, path))
            .send()
            .await?;
        match response.status() {
            StatusCode::OK => Ok(Some(BlobInfo {
                name: path.as_str().to_owned(),
                size: response
                    .headers()
                    .get("content-length")
                    .and_then(|value| value.to_str().ok()?.parse().ok())
                    .unwrap_or(0),
                blake3: hash_header(&response),
            })),
            StatusCode::NOT_FOUND => Ok(None),
            _ => Err(refused(
                &response,
                format!("reading the properties of {path}"),
            )),
        }
    }

    // [spec:blobby:req:storage.blobs.upload+1]
    fn creating(&self, url: Url, path: &BlobPath, blake3: Blake3Hash) -> RequestBuilder {
        self.request(reqwest::Method::PUT, url)
            .header("If-None-Match", "*")
            .header(HASH_HEADER, blake3.to_string())
            .header("x-ms-blob-content-type", content_type(path))
    }

    // [spec:blobby:req:storage.blobs.upload+1]
    fn created(response: Response, path: &BlobPath) -> Result<(), BlobError> {
        match response.status() {
            StatusCode::CREATED => Ok(()),
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => {
                Err(BlobError::Exists(path.clone()))
            }
            _ => Err(refused(&response, format!("creating {path}"))),
        }
    }

    /// Uploads `file` through the links `upload_link` gives, which name the one blob at `path`,
    /// reading it once, and answers the BLAKE3 hash of what it sent, which it records.
    // [spec:blobby:req:storage.blobs.upload+1]
    // [spec:blobby:req:storage.blobs.upload-renewal]
    pub async fn upload_file(
        &self,
        upload_link: &impl UploadLink,
        path: &BlobPath,
        file: &Path,
    ) -> Result<Blake3Hash, BlobError> {
        let size = tokio::fs::metadata(file).await?.len();
        let block_size = self.block_size as u64;
        let blocks = size.div_ceil(block_size).max(1);
        if blocks > MAX_BLOCKS {
            return Err(BlobError::TooLarge(size));
        }
        let mut source = tokio::fs::File::open(file).await?;

        if blocks == 1 {
            let mut body = Vec::with_capacity(size as usize);
            source.read_to_end(&mut body).await?;
            let blake3 = Blake3Hash::from(*blake3::hash(&body).as_bytes());
            let request = self
                .creating(upload_link.url().await?, path, blake3)
                .header("x-ms-blob-type", "BlockBlob");
            let response = self.with_body(request, body).send().await?;
            Self::created(response, path)?;
            return Ok(blake3);
        }

        let hasher = std::sync::Mutex::new(blake3::Hasher::new());
        let hashing = &hasher;
        let reads = stream::try_unfold((source, 0_u64), |(mut source, index)| async move {
            if index == blocks {
                return Ok(None);
            }
            let mut block = vec![0_u8; self.block_size];
            let mut filled = 0;
            while filled < block.len() {
                let read = source.read(&mut block[filled..]).await?;
                if read == 0 {
                    break;
                }
                filled += read;
            }
            block.truncate(filled);
            hashing.lock().expect("hashing never panics").update(&block);
            Ok::<_, BlobError>(Some(((index, block), (source, index + 1))))
        });
        reads
            .map_ok(|(index, block)| async move {
                let mut put = upload_link.url().await?;
                put.query_pairs_mut()
                    .append_pair("comp", "block")
                    .append_pair("blockid", &block_id(index));
                let request = self.request(reqwest::Method::PUT, put);
                let response = self.with_body(request, block).send().await?;
                if response.status() == StatusCode::CREATED {
                    Ok(())
                } else {
                    Err(refused(
                        &response,
                        format!("uploading block {index} of {path}"),
                    ))
                }
            })
            .try_buffer_unordered(BLOCKS_IN_FLIGHT)
            .try_collect::<()>()
            .await?;

        let hasher = hasher.into_inner().expect("hashing never panics");
        let blake3 = Blake3Hash::from(*hasher.finalize().as_bytes());
        let mut commit = upload_link.url().await?;
        commit.query_pairs_mut().append_pair("comp", "blocklist");
        let response = self
            .creating(commit, path, blake3)
            .body(block_list(blocks))
            .send()
            .await?;
        Self::created(response, path)?;
        Ok(blake3)
    }

    // [spec:blobby:req:storage.blobs.download]
    pub async fn download(
        &self,
        link: &Url,
        path: &BlobPath,
        sink: &mut (impl AsyncWrite + Unpin),
    ) -> Result<Download, BlobError> {
        let response = self
            .request(reqwest::Method::GET, blob_url(link, path))
            .send()
            .await?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND => return Err(BlobError::NotFound(path.clone())),
            _ => return Err(refused(&response, format!("downloading {path}"))),
        }
        let expected = hash_header(&response);
        let mut hasher = blake3::Hasher::new();
        let mut size = 0_u64;
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            hasher.update(&chunk);
            sink.write_all(&chunk).await?;
            size += chunk.len() as u64;
            self.moved(chunk.len() as u64);
        }
        sink.flush().await?;
        let actual = Blake3Hash::from(*hasher.finalize().as_bytes());
        match expected {
            Some(expected) if expected != actual => Err(BlobError::HashMismatch {
                path: path.clone(),
                expected,
                actual,
            }),
            _ => Ok(Download {
                size,
                blake3: actual,
                verified: expected.is_some(),
            }),
        }
    }

    // [spec:blobby:req:storage.blobs.delete]
    pub async fn delete(&self, link: &Url, path: &BlobPath) -> Result<bool, BlobError> {
        let response = self
            .request(reqwest::Method::DELETE, blob_url(link, path))
            .send()
            .await?;
        match response.status() {
            StatusCode::ACCEPTED => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            _ => Err(refused(&response, format!("deleting {path}"))),
        }
    }

    // [spec:blobby:req:storage.blobs.containers]
    pub async fn containers(&self, listing_link: &Url) -> Result<Vec<String>, BlobError> {
        let mut containers = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let mut url = listing_link.clone();
            {
                let mut query = url.query_pairs_mut();
                if let Some(page_size) = self.page_size {
                    query.append_pair("maxresults", &page_size.to_string());
                }
                if let Some(marker) = &marker {
                    query.append_pair("marker", marker);
                }
            }
            let response = self.request(reqwest::Method::GET, url).send().await?;
            if response.status() != StatusCode::OK {
                return Err(refused(&response, "listing the containers".to_owned()));
            }
            let (names, next_marker) = parse_containers(&response.text().await?)?;
            containers.extend(names);
            match next_marker {
                Some(next) => marker = Some(next),
                None => return Ok(containers),
            }
        }
    }

    /// Creates the container `creation_link` names: `false` when it already exists.
    // [spec:blobby:req:storage.blobs.create-container]
    pub async fn create_container(&self, creation_link: &Url) -> Result<bool, BlobError> {
        let response = self
            .request(reqwest::Method::PUT, creation_link.clone())
            .header(reqwest::header::CONTENT_LENGTH, 0)
            .send()
            .await?;
        match response.status() {
            StatusCode::CREATED => Ok(true),
            StatusCode::CONFLICT => Ok(false),
            _ => Err(refused(&response, "creating a container".to_owned())),
        }
    }

    /// Deletes the container `deletion_link` names: `false` when there is none.
    // [spec:blobby:req:storage.blobs.delete-container]
    pub async fn delete_container(&self, deletion_link: &Url) -> Result<bool, BlobError> {
        let response = self
            .request(reqwest::Method::DELETE, deletion_link.clone())
            .send()
            .await?;
        match response.status() {
            StatusCode::ACCEPTED => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            _ => Err(refused(&response, "deleting a container".to_owned())),
        }
    }
}

fn hash_header(response: &Response) -> Option<Blake3Hash> {
    response
        .headers()
        .get(HASH_HEADER)
        .and_then(|value| Blake3Hash::parse(value.to_str().ok()?).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";

    // [spec:blobby:req:storage.blobs.addressing/test]
    #[test]
    fn blob_urls_add_path_segments_and_keep_signature() {
        let link =
            Url::parse("https://acct.blob.core.windows.net/speech-sme?sv=2021-08-06&sig=abc%2B")
                .unwrap();
        let url = blob_url(&link, &BlobPath::parse("čállin/take #1?.wav").unwrap());
        assert_eq!(
            url.as_str(),
            "https://acct.blob.core.windows.net/speech-sme/%C4%8D%C3%A1llin/take%20%231%3F.wav?sv=2021-08-06&sig=abc%2B"
        );
    }

    // [spec:blobby:req:storage.blobs.content-type/test]
    #[test]
    fn content_types_follow_the_extension() {
        for (path, expected) in [
            ("a.wav", "audio/wav"),
            ("a.WAV", "audio/wav"),
            ("a.flac", "audio/flac"),
            ("a.mp3", "audio/mpeg"),
            ("a.ogg", "audio/ogg"),
            ("a.opus", "audio/ogg"),
            ("a.m4a", "audio/mp4"),
            ("notes.txt", "text/plain; charset=utf-8"),
            ("meta.json", "application/json"),
            ("archive.tar.gz", "application/octet-stream"),
            ("README", "application/octet-stream"),
        ] {
            assert_eq!(
                content_type(&BlobPath::parse(path).unwrap()),
                expected,
                "{path}"
            );
        }
    }

    // [spec:blobby:req:storage.blobs.upload+1/test]
    #[test]
    fn block_ids_share_length_and_commit_in_order() {
        let ids: Vec<String> = [0, 7, 49_999].into_iter().map(block_id).collect();
        assert!(ids.iter().all(|id| id.len() == ids[0].len()));
        assert_eq!(STANDARD.decode(&ids[1]).unwrap(), b"00000007");
        let list = block_list(2);
        assert!(list.find(&block_id(0)).unwrap() < list.find(&block_id(1)).unwrap());
    }

    // [spec:blobby:req:storage.blobs.containers/test]
    #[test]
    fn container_listings_parse_names_and_markers() {
        let page = "<?xml version=\"1.0\" encoding=\"utf-8\"?><EnumerationResults ServiceEndpoint=\"https://acct.blob.core.windows.net/\"><Containers><Container><Name>sme</Name><Properties><Etag>x</Etag></Properties></Container><Container><Name>$logs</Name></Container></Containers><NextMarker>next</NextMarker></EnumerationResults>";
        assert_eq!(
            parse_containers(page).unwrap(),
            (
                vec!["sme".to_owned(), "$logs".to_owned()],
                Some("next".to_owned())
            )
        );
        let last = "<EnumerationResults><Containers /><NextMarker /></EnumerationResults>";
        assert_eq!(parse_containers(last).unwrap(), (Vec::new(), None));
        assert!(parse_containers("<EnumerationResults><Containers></Blobs>").is_err());
    }

    // [spec:blobby:req:storage.blobs.list/test]
    // [spec:blobby:req:storage.blobs.list-level/test]
    #[test]
    fn listings_parse_names_sizes_hashes_and_markers() {
        let xml = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<EnumerationResults ServiceEndpoint="https://acct.blob.core.windows.net/" ContainerName="speech-sme">
  <Blobs>
    <Blob><Name>takes/A&amp;B.wav</Name><Properties><Content-Length>42</Content-Length></Properties><Metadata><blake3>{HASH}</blake3></Metadata></Blob>
    <Blob><Name>notes.txt</Name><Properties><Content-Length>0</Content-Length></Properties><Metadata><blake3>not-a-hash</blake3></Metadata></Blob>
    <Blob><Name>&#269;&#225;llin.wav</Name><Properties><Content-Length>7</Content-Length></Properties><Metadata /></Blob>
    <BlobPrefix><Name>takes/2026/</Name></BlobPrefix>
  </Blobs>
  <NextMarker>page-2</NextMarker>
</EnumerationResults>"#
        );
        let Level {
            blobs,
            prefixes,
            next_marker,
        } = parse_listing(&xml).unwrap();
        assert_eq!(next_marker.as_deref(), Some("page-2"));
        assert_eq!(prefixes, ["takes/2026/"]);
        assert_eq!(blobs.len(), 3);
        assert_eq!(blobs[0].name, "takes/A&B.wav");
        assert_eq!(blobs[0].size, 42);
        assert_eq!(blobs[0].blake3.unwrap().to_string(), HASH);
        assert_eq!(blobs[1].blake3, None);
        assert_eq!(blobs[2].name, "čállin.wav");

        let last = "<EnumerationResults><Blobs /><NextMarker /></EnumerationResults>";
        assert_eq!(parse_listing(last).unwrap(), Level::default());
        assert!(parse_listing("<EnumerationResults><Blobs><Blob><Name>x</Name></Blob></Blobs></EnumerationResults>").is_err());
    }

    // [spec:blobby:def:storage.blobs+1/test]
    #[tokio::test]
    async fn request_errors_do_not_carry_the_signature() {
        let link = Url::parse("http://127.0.0.1:9/speech-sme?sv=2021-08-06&sig=c2VjcmV0").unwrap();
        let error = Blobs::default()
            .properties(&link, &BlobPath::parse("a.wav").unwrap())
            .await
            .unwrap_err();
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("c2VjcmV0"), "{rendered}");
    }
}
