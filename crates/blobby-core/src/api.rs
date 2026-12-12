use std::{fmt, net::IpAddr};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::{BlobPath, StoreName};

// [spec:blobby:def:api+2]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub github_client_id: String,
    pub github_url: Url,
}

// [spec:blobby:def:api+2]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRequest {
    pub github_token: String,
}

// [spec:blobby:req:api.redaction]
impl fmt::Debug for SessionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionRequest")
            .field("github_token", &"[REDACTED]")
            .finish()
    }
}

// [spec:blobby:def:api+2]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionResponse {
    pub token: String,
    pub login: String,
    pub expires_at: Timestamp,
}

// [spec:blobby:req:api.redaction]
impl fmt::Debug for SessionResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionResponse")
            .field("token", &"[REDACTED]")
            .field("login", &self.login)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

// [spec:blobby:def:api+2]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreAccess {
    pub store: StoreName,
    pub read: bool,
    pub upload: bool,
    pub delete: bool,
}

// [spec:blobby:def:api+2]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreList {
    pub stores: Vec<StoreAccess>,
    /// Whether the caller may create and remove stores.
    pub admin: bool,
}

/// Asks to create a store.
// [spec:blobby:def:api+2]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateStoreRequest {
    pub store: StoreName,
}

/// Asks for a link to upload one file. The server refuses it when something is stored at `path`.
// [spec:blobby:def:api+2]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadRequest {
    pub path: BlobPath,
}

/// A link whose query holds a signature, so whoever holds it can read the store, or upload one
/// file, until `expires_at`.
// [spec:blobby:def:api+2]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkResponse {
    pub url: Url,
    pub expires_at: Timestamp,
}

// [spec:blobby:req:api.redaction]
impl fmt::Debug for LinkResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut unsigned = self.url.clone();
        unsigned.set_query(None);
        f.debug_struct("LinkResponse")
            .field("url", &unsigned.as_str())
            .field("signature", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

// [spec:blobby:def:api+2]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    Unavailable,
}

// [spec:blobby:def:api+2]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

/// Whether `url` may serve blobby: `https`, or plain `http` only on this machine, for development.
// [spec:blobby:req:api.public-url]
pub fn is_public_url(url: &Url) -> bool {
    match (url.scheme(), url.host()) {
        ("https", Some(_)) => true,
        ("http", Some(Host::Domain(domain))) => domain == "localhost",
        ("http", Some(Host::Ipv4(address))) => IpAddr::V4(address).is_loopback(),
        ("http", Some(Host::Ipv6(address))) => IpAddr::V6(address).is_loopback(),
        _ => false,
    }
}

/// The URL of every endpoint, below the server's base URL.
// [spec:blobby:def:api+2]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    base: Url,
}

impl Endpoints {
    pub fn new(base: Url) -> Self {
        Self { base }
    }

    // [spec:blobby:req:api.endpoints+2]
    fn endpoint<'a>(&self, segments: impl IntoIterator<Item = &'a str>) -> Url {
        let mut url = self.base.clone();
        url.set_query(None);
        url.set_fragment(None);
        url.path_segments_mut()
            .expect("a server base URL has a path")
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(segments);
        url
    }

    // [spec:blobby:req:api.endpoints+2]
    pub fn info(&self) -> Url {
        self.endpoint(["info"])
    }

    // [spec:blobby:req:api.endpoints+2]
    pub fn session(&self) -> Url {
        self.endpoint(["session"])
    }

    // [spec:blobby:req:api.endpoints+2]
    pub fn stores(&self) -> Url {
        self.endpoint(["stores"])
    }

    // [spec:blobby:req:api.endpoints+2]
    pub fn store(&self, store: &StoreName) -> Url {
        self.endpoint(["stores", store.as_str()])
    }

    // [spec:blobby:req:api.endpoints+2]
    pub fn links(&self, store: &StoreName) -> Url {
        self.endpoint(["stores", store.as_str(), "links"])
    }

    // [spec:blobby:req:api.endpoints+2]
    pub fn uploads(&self, store: &StoreName) -> Url {
        self.endpoint(["stores", store.as_str(), "uploads"])
    }

    // [spec:blobby:req:api.endpoints+2]
    pub fn file(&self, store: &StoreName, path: &BlobPath) -> Url {
        self.endpoint(
            ["stores", store.as_str(), "files"]
                .into_iter()
                .chain(path.segments()),
        )
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use serde_json::json;

    use super::*;

    fn endpoints(base: &str) -> Endpoints {
        Endpoints::new(Url::parse(base).unwrap())
    }

    // [spec:blobby:req:api.endpoints+2/test]
    #[test]
    fn endpoints_sit_below_the_base_url() {
        for base in ["https://blobby.example.org", "https://blobby.example.org/"] {
            let e = endpoints(base);
            assert_eq!(e.info().as_str(), "https://blobby.example.org/api/v1/info");
            assert_eq!(
                e.session().as_str(),
                "https://blobby.example.org/api/v1/session"
            );
            assert_eq!(
                e.stores().as_str(),
                "https://blobby.example.org/api/v1/stores"
            );
        }
        let nested = endpoints("https://example.org/blobby/");
        let sme = StoreName::parse("sme").unwrap();
        assert_eq!(
            nested.store(&sme).as_str(),
            "https://example.org/blobby/api/v1/stores/sme"
        );
        assert_eq!(
            nested.links(&sme).as_str(),
            "https://example.org/blobby/api/v1/stores/sme/links"
        );
        assert_eq!(
            nested.uploads(&sme).as_str(),
            "https://example.org/blobby/api/v1/stores/sme/uploads"
        );
        let path = BlobPath::parse("čállin/take #1?.wav").unwrap();
        assert_eq!(
            nested.file(&sme, &path).as_str(),
            "https://example.org/blobby/api/v1/stores/sme/files/%C4%8D%C3%A1llin/take%20%231%3F.wav"
        );
    }

    // [spec:blobby:def:api+2/test]
    #[test]
    fn messages_use_snake_case_json() {
        let access = StoreAccess {
            store: StoreName::parse("sme").unwrap(),
            read: true,
            upload: true,
            delete: false,
        };
        assert_eq!(
            serde_json::to_value(&StoreList {
                stores: vec![access],
                admin: false,
            })
            .unwrap(),
            json!({
                "stores": [{ "store": "sme", "read": true, "upload": true, "delete": false }],
                "admin": false
            })
        );
        assert_eq!(
            serde_json::to_value(CreateStoreRequest {
                store: StoreName::parse("sma").unwrap()
            })
            .unwrap(),
            json!({ "store": "sma" })
        );
        assert!(serde_json::from_value::<CreateStoreRequest>(json!({ "store": "se" })).is_err());
        assert_eq!(
            serde_json::to_value(UploadRequest {
                path: BlobPath::parse("takes/one.wav").unwrap()
            })
            .unwrap(),
            json!({ "path": "takes/one.wav" })
        );
        assert_eq!(
            serde_json::to_value(ErrorCode::Conflict).unwrap(),
            json!("conflict")
        );
        let error: ApiError =
            serde_json::from_value(json!({ "code": "not_found", "message": "no such store" }))
                .unwrap();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.to_string(), "no such store");

        let expires_at = Timestamp::from_second(1_800_000_000).unwrap();
        let session = SessionResponse {
            token: "trapezia_session.v1.x".to_string(),
            login: "octocat".to_string(),
            expires_at,
        };
        let value = serde_json::to_value(&session).unwrap();
        assert_eq!(value["expires_at"], "2027-01-15T08:00:00Z");
        assert_eq!(
            serde_json::from_value::<SessionResponse>(value).unwrap(),
            session
        );
    }

    // [spec:blobby:req:api.names/test]
    #[test]
    fn names_cross_the_wire_only_when_valid() {
        let access: StoreAccess = serde_json::from_value(
            json!({ "store": "smj", "read": true, "upload": false, "delete": false }),
        )
        .unwrap();
        assert_eq!(access.store.as_str(), "smj");
        assert!(
            serde_json::from_value::<StoreAccess>(
                json!({ "store": "S M J", "read": true, "upload": false, "delete": false })
            )
            .is_err()
        );

        let path: BlobPath = serde_json::from_value(json!("a/b.wav")).unwrap();
        assert_eq!(serde_json::to_value(&path).unwrap(), json!("a/b.wav"));
        for bad in [json!("../etc/passwd"), json!("a//b"), json!(7)] {
            assert!(serde_json::from_value::<BlobPath>(bad).is_err());
        }
    }

    // [spec:blobby:req:api.public-url/test]
    #[test]
    fn only_https_or_loopback_http_is_public() {
        for url in [
            "https://blobby.example.org/",
            "http://localhost:8080/",
            "http://127.0.0.1/",
            "http://[::1]:3000/",
        ] {
            assert!(is_public_url(&Url::parse(url).unwrap()), "{url}");
        }
        for url in [
            "http://blobby.example.org/",
            "http://10.0.0.1/",
            "ftp://blobby.example.org/",
            "file:///tmp/blobby",
        ] {
            assert!(!is_public_url(&Url::parse(url).unwrap()), "{url}");
        }
    }

    // [spec:blobby:req:api.redaction/test]
    #[test]
    fn debug_output_hides_tokens_and_signatures() {
        let request = SessionRequest {
            github_token: "gho_secret".to_string(),
        };
        assert!(!format!("{request:?}").contains("gho_secret"));
        let session = SessionResponse {
            token: "trapezia_session.v1.secret".to_string(),
            login: "octocat".to_string(),
            expires_at: Timestamp::now(),
        };
        assert!(!format!("{session:?}").contains("secret"));
        let link = LinkResponse {
            url: Url::parse("https://acct.blob.core.windows.net/sme?sv=1&sig=c2lnbmF0dXJl")
                .unwrap(),
            expires_at: Timestamp::now() + SignedDuration::from_hours(1),
        };
        let rendered = format!("{link:?}");
        assert!(rendered.contains("https://acct.blob.core.windows.net/sme"));
        assert!(!rendered.contains("c2lnbmF0dXJl"));
    }
}
