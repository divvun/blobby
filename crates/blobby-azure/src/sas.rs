use std::{fmt, net::IpAddr};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit as _, Mac as _};
use jiff::{SignedDuration, Timestamp};
use secrecy::{ExposeSecret as _, SecretSlice};
use sha2::Sha256;
use url::{Host, Url};

use blobby_core::BlobPath;

/// The Blob service version every link is signed for.
const VERSION: &str = "2021-08-06";
const MAX_LINK_LIFETIME: SignedDuration = SignedDuration::from_hours(24);
const ACCOUNT_LINK_LIFETIME: SignedDuration = SignedDuration::from_mins(15);
const MIN_KEY_BYTES: usize = 32;

// [spec:blobby:def:storage.account+1]
#[derive(Debug, thiserror::Error)]
pub enum AzureError {
    #[error("a storage account name is 3 to 24 lowercase ASCII letters and digits")]
    Account,
    #[error("the storage key is not base64 of at least 32 bytes")]
    Key,
    #[error("the storage endpoint {0} is neither https nor plain http to a loopback address")]
    Endpoint(Url),
    #[error(
        "a container name is 3 to 63 lowercase ASCII letters, digits, and single hyphens, starting and ending with a letter or digit"
    )]
    ContainerName,
    #[error("a link must expire in the future and within 24 hours")]
    Lifetime,
}

// [spec:blobby:def:storage.account+1]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContainerName(String);

impl ContainerName {
    // [spec:blobby:syn:storage.container-name]
    pub fn parse(value: &str) -> Result<Self, AzureError> {
        let bytes = value.as_bytes();
        let well_formed = (3..=63).contains(&bytes.len())
            && bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
            && !value.contains("--");
        if well_formed {
            Ok(Self(value.to_owned()))
        } else {
            Err(AzureError::ContainerName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContainerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a container link lets its holder do. None can create or replace a blob; that takes an
/// upload link, which names one blob.
// [spec:blobby:def:storage.account+1]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    Read,
    Delete,
}

impl Access {
    // [spec:blobby:req:storage.sas.permissions+1]
    pub fn permissions(self) -> &'static str {
        match self {
            Access::Read => "rl",
            Access::Delete => "d",
        }
    }
}

/// Azure accepts block uploads only with `w`, which could also replace a blob, so upload links
/// name exactly one blob.
// [spec:blobby:req:storage.sas.permissions+1]
const UPLOAD_PERMISSIONS: &str = "cw";

/// A container or blob URL whose query carries a signature, valid until `expires_at`.
// [spec:blobby:def:storage.account+1]
#[derive(Clone, PartialEq, Eq)]
pub struct StoreLink {
    url: Url,
    expires_at: Timestamp,
}

impl StoreLink {
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn expires_at(&self) -> Timestamp {
        self.expires_at
    }
}

// [spec:blobby:req:storage.account+1]
impl fmt::Debug for StoreLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut unsigned = self.url.clone();
        unsigned.set_query(None);
        f.debug_struct("StoreLink")
            .field("url", &unsigned.as_str())
            .field("signature", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

// [spec:blobby:def:storage.account+1]
pub struct Account {
    name: String,
    key: SecretSlice<u8>,
    endpoint: Url,
}

// [spec:blobby:req:storage.account+1]
impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("name", &self.name)
            .field("key", &"[REDACTED]")
            .field("endpoint", &self.endpoint.as_str())
            .finish()
    }
}

// [spec:blobby:req:storage.account+1]
fn endpoint_allowed(endpoint: &Url) -> bool {
    match endpoint.scheme() {
        "https" => endpoint.host().is_some(),
        "http" => match endpoint.host() {
            Some(Host::Domain(domain)) => domain == "localhost",
            Some(Host::Ipv4(address)) => IpAddr::V4(address).is_loopback(),
            Some(Host::Ipv6(address)) => IpAddr::V6(address).is_loopback(),
            None => false,
        },
        _ => false,
    }
}

fn format_expiry(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl Account {
    // [spec:blobby:req:storage.account+1]
    pub fn new(name: &str, key: &str, endpoint: Option<Url>) -> Result<Self, AzureError> {
        let valid_name = (3..=24).contains(&name.len())
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        if !valid_name {
            return Err(AzureError::Account);
        }
        let key = STANDARD.decode(key).map_err(|_| AzureError::Key)?;
        if key.len() < MIN_KEY_BYTES {
            return Err(AzureError::Key);
        }
        let endpoint = match endpoint {
            Some(endpoint) => endpoint,
            None => Url::parse(&format!("https://{name}.blob.core.windows.net/"))
                .map_err(|_| AzureError::Account)?,
        };
        if !endpoint_allowed(&endpoint) {
            return Err(AzureError::Endpoint(endpoint));
        }
        Ok(Self {
            name: name.to_owned(),
            key: SecretSlice::from(key),
            endpoint,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn container_url(&self, container: &ContainerName) -> Url {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .expect("an http or https endpoint has a path")
            .pop_if_empty()
            .push(container.as_str());
        url
    }

    fn protocol(&self) -> &'static str {
        if self.endpoint.scheme() == "https" {
            "https"
        } else {
            ""
        }
    }

    // [spec:blobby:req:storage.sas.signature]
    fn sign(&self, string_to_sign: &str) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key.expose_secret())
            .expect("HMAC accepts keys of any length");
        mac.update(string_to_sign.as_bytes());
        STANDARD.encode(mac.finalize().into_bytes())
    }

    /// Signs a service SAS for `resource` (`/blob/<account>/...`) of type `resource_type`, as
    /// the query of `url`.
    // [spec:blobby:req:storage.sas.signature]
    // [spec:blobby:req:storage.sas.lifetime+1]
    // [spec:blobby:req:storage.sas.upload-link]
    fn service_link(
        &self,
        mut url: Url,
        resource: &str,
        resource_type: &str,
        permissions: &str,
        expires_at: Timestamp,
    ) -> Result<StoreLink, AzureError> {
        let now = Timestamp::now();
        if expires_at <= now || expires_at > now + MAX_LINK_LIFETIME {
            return Err(AzureError::Lifetime);
        }
        let expires_at =
            Timestamp::from_second(expires_at.as_second()).map_err(|_| AzureError::Lifetime)?;
        let expiry = format_expiry(expires_at);
        let protocol = self.protocol();
        let string_to_sign = [
            permissions,
            "",
            &expiry,
            resource,
            "",
            "",
            protocol,
            VERSION,
            resource_type,
            "",
            "",
            "",
            "",
            "",
            "",
            "",
        ]
        .join("\n");
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("sv", VERSION)
                .append_pair("sr", resource_type)
                .append_pair("sp", permissions)
                .append_pair("se", &expiry);
            if !protocol.is_empty() {
                query.append_pair("spr", protocol);
            }
            query.append_pair("sig", &self.sign(&string_to_sign));
        }
        Ok(StoreLink { url, expires_at })
    }

    // [spec:blobby:req:storage.sas.permissions+1]
    // [spec:blobby:req:storage.sas.signature]
    pub fn container_link(
        &self,
        container: &ContainerName,
        access: Access,
        expires_at: Timestamp,
    ) -> Result<StoreLink, AzureError> {
        self.service_link(
            self.container_url(container),
            &format!("/blob/{}/{container}", self.name),
            "c",
            access.permissions(),
            expires_at,
        )
    }

    // [spec:blobby:req:storage.sas.upload-link]
    // [spec:blobby:req:storage.sas.blob-read-link]
    fn blob_link(
        &self,
        container: &ContainerName,
        path: &BlobPath,
        permissions: &str,
        expires_at: Timestamp,
    ) -> Result<StoreLink, AzureError> {
        let mut url = self.container_url(container);
        url.path_segments_mut()
            .expect("an http or https endpoint has a path")
            .extend(path.segments());
        self.service_link(
            url,
            &format!("/blob/{}/{container}/{path}", self.name),
            "b",
            permissions,
            expires_at,
        )
    }

    /// A link that can write the one blob at `path`. Issue it only when nothing is stored there.
    // [spec:blobby:req:storage.sas.permissions+1]
    // [spec:blobby:req:storage.sas.upload-link]
    pub fn upload_link(
        &self,
        container: &ContainerName,
        path: &BlobPath,
        expires_at: Timestamp,
    ) -> Result<StoreLink, AzureError> {
        self.blob_link(container, path, UPLOAD_PERMISSIONS, expires_at)
    }

    /// A link that can only read the one blob at `path`, for a browser to play it.
    // [spec:blobby:req:storage.sas.blob-read-link]
    pub fn blob_read_link(
        &self,
        container: &ContainerName,
        path: &BlobPath,
        expires_at: Timestamp,
    ) -> Result<StoreLink, AzureError> {
        self.blob_link(container, path, "r", expires_at)
    }

    /// A link to create `container`, for provisioning stores.
    // [spec:blobby:req:storage.sas.container-creation]
    pub fn container_creation_link(&self, container: &ContainerName) -> Url {
        let mut url = self.container_url(container);
        url.query_pairs_mut().append_pair("restype", "container");
        self.account_link(url, "c", "c")
    }

    // [spec:blobby:req:storage.sas.container-listing]
    pub fn container_listing_link(&self) -> Url {
        let mut url = self.endpoint.clone();
        url.query_pairs_mut().append_pair("comp", "list");
        self.account_link(url, "s", "l")
    }

    /// A link to delete `container`, for removing an empty store.
    // [spec:blobby:req:storage.sas.container-deletion]
    pub fn container_deletion_link(&self, container: &ContainerName) -> Url {
        let mut url = self.container_url(container);
        url.query_pairs_mut().append_pair("restype", "container");
        self.account_link(url, "c", "d")
    }

    /// `url` with an account SAS for the blob service granting `permissions` on
    /// `resource_types`, lasting 15 minutes.
    // [spec:blobby:req:storage.sas.container-creation]
    fn account_link(&self, mut url: Url, resource_types: &str, permissions: &str) -> Url {
        let expiry = format_expiry(Timestamp::now() + ACCOUNT_LINK_LIFETIME);
        let protocol = self.protocol();
        let string_to_sign = [
            self.name.as_str(),
            permissions,
            "b",
            resource_types,
            "",
            &expiry,
            "",
            protocol,
            VERSION,
            "",
            "",
        ]
        .join("\n");
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("sv", VERSION)
                .append_pair("ss", "b")
                .append_pair("srt", resource_types)
                .append_pair("sp", permissions)
                .append_pair("se", &expiry);
            if !protocol.is_empty() {
                query.append_pair("spr", protocol);
            }
            query.append_pair("sig", &self.sign(&string_to_sign));
        }
        url
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Azurite's published development key.
    const KEY: &str =
        "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

    fn account() -> Account {
        Account::new("blobbytest", KEY, None).unwrap()
    }

    fn query(url: &Url) -> HashMap<String, String> {
        url.query_pairs().into_owned().collect()
    }

    /// Container names `ContainerName::parse` must accept and reject.
    // [spec:blobby:syn:storage.container-name/test]
    const CONTAINERS: &[(&str, bool)] = &[
        ("sme", true),
        ("speech-sme", true),
        ("a1b", true),
        ("9to5", true),
        ("ab", false),
        ("-sme", false),
        ("sme-", false),
        ("speech--sme", false),
        ("Speech", false),
        ("speech_sme", false),
        ("sámi", false),
    ];

    // [spec:blobby:def:storage.account+1/test]
    // [spec:blobby:syn:storage.container-name/test]
    #[test]
    fn container_name_corpus() {
        for (name, valid) in CONTAINERS {
            assert_eq!(ContainerName::parse(name).is_ok(), *valid, "{name}");
        }
        assert!(ContainerName::parse(&"a".repeat(63)).is_ok());
        assert!(ContainerName::parse(&"a".repeat(64)).is_err());
    }

    // [spec:blobby:req:storage.account+1/test]
    #[test]
    fn accounts_validate_name_key_and_endpoint() {
        assert!(matches!(
            Account::new("ab", KEY, None),
            Err(AzureError::Account)
        ));
        assert!(matches!(
            Account::new("Blobby", KEY, None),
            Err(AzureError::Account)
        ));
        assert!(matches!(
            Account::new("blobby", "not base64!", None),
            Err(AzureError::Key)
        ));
        assert!(matches!(
            Account::new("blobby", &STANDARD.encode([0; 16]), None),
            Err(AzureError::Key)
        ));
        assert_eq!(
            account()
                .container_url(&ContainerName::parse("sme").unwrap())
                .as_str(),
            "https://blobbytest.blob.core.windows.net/sme"
        );
        for allowed in [
            "http://127.0.0.1:10000/devstoreaccount1",
            "http://localhost:10000/devstoreaccount1",
            "http://[::1]:10000/devstoreaccount1",
            "https://storage.example/",
        ] {
            assert!(Account::new("blobby", KEY, Some(Url::parse(allowed).unwrap())).is_ok());
        }
        for refused in ["http://storage.example/", "ftp://127.0.0.1/"] {
            assert!(matches!(
                Account::new("blobby", KEY, Some(Url::parse(refused).unwrap())),
                Err(AzureError::Endpoint(_))
            ));
        }
    }

    // [spec:blobby:req:storage.account+1/test]
    #[test]
    fn debug_output_hides_the_key_and_signature() {
        let account = account();
        assert!(!format!("{account:?}").contains(KEY));
        let link = account
            .container_link(
                &ContainerName::parse("sme").unwrap(),
                Access::Read,
                Timestamp::now() + SignedDuration::from_hours(1),
            )
            .unwrap();
        let signature = query(link.url())["sig"].clone();
        assert!(!format!("{link:?}").contains(&signature));
    }

    // [spec:blobby:req:storage.sas.permissions+1/test]
    #[test]
    fn each_access_grants_exactly_its_permissions() {
        let account = account();
        let container = ContainerName::parse("sme").unwrap();
        for (access, permissions) in [(Access::Read, "rl"), (Access::Delete, "d")] {
            let link = account
                .container_link(
                    &container,
                    access,
                    Timestamp::now() + SignedDuration::from_hours(1),
                )
                .unwrap();
            let sp = query(link.url())["sp"].clone();
            assert_eq!(sp, permissions);
            assert!(!sp.contains('w') && !sp.contains('c'));
        }
        let upload = account
            .upload_link(
                &container,
                &BlobPath::parse("takes/one.wav").unwrap(),
                Timestamp::now() + SignedDuration::from_hours(1),
            )
            .unwrap();
        let q = query(upload.url());
        assert_eq!((q["sp"].as_str(), q["sr"].as_str()), ("cw", "b"));
        assert!(upload.url().path().ends_with("/sme/takes/one.wav"));
    }

    // [spec:blobby:req:storage.sas.signature/test]
    #[test]
    fn links_carry_a_container_service_sas() {
        let account = account();
        let container = ContainerName::parse("speech-sme").unwrap();
        let expires_at: Timestamp = (Timestamp::now() + SignedDuration::from_hours(2))
            .round(jiff::Unit::Second)
            .unwrap();
        let link = account
            .container_link(&container, Access::Read, expires_at)
            .unwrap();
        let q = query(link.url());
        assert_eq!(q["sv"], "2021-08-06");
        assert_eq!(q["sr"], "c");
        assert_eq!(q["spr"], "https");
        assert_eq!(
            q["se"],
            expires_at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
        );
        assert_eq!(link.expires_at().as_second(), expires_at.as_second());

        let string_to_sign = format!(
            "rl\n\n{}\n/blob/blobbytest/speech-sme\n\n\nhttps\n2021-08-06\nc\n\n\n\n\n\n\n",
            q["se"]
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(&STANDARD.decode(KEY).unwrap()).unwrap();
        mac.update(string_to_sign.as_bytes());
        assert_eq!(q["sig"], STANDARD.encode(mac.finalize().into_bytes()));

        let local = Account::new(
            "devstoreaccount1",
            KEY,
            Some(Url::parse("http://127.0.0.1:10000/devstoreaccount1").unwrap()),
        )
        .unwrap();
        let link = local
            .container_link(&container, Access::Read, expires_at)
            .unwrap();
        assert!(!query(link.url()).contains_key("spr"));
        assert!(
            link.url()
                .as_str()
                .starts_with("http://127.0.0.1:10000/devstoreaccount1/speech-sme?")
        );
    }

    // [spec:blobby:req:storage.sas.upload-link/test]
    #[test]
    fn upload_links_sign_exactly_one_blob() {
        let account = account();
        let container = ContainerName::parse("speech-sme").unwrap();
        let path = BlobPath::parse("takes/čállin 1.wav").unwrap();
        let link = account
            .upload_link(
                &container,
                &path,
                Timestamp::now() + SignedDuration::from_hours(4),
            )
            .unwrap();
        assert_eq!(
            link.url().as_str().split('?').next().unwrap(),
            "https://blobbytest.blob.core.windows.net/speech-sme/takes/%C4%8D%C3%A1llin%201.wav"
        );
        let q = query(link.url());
        let string_to_sign = format!(
            "cw\n\n{}\n/blob/blobbytest/speech-sme/takes/čállin 1.wav\n\n\nhttps\n2021-08-06\nb\n\n\n\n\n\n\n",
            q["se"]
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(&STANDARD.decode(KEY).unwrap()).unwrap();
        mac.update(string_to_sign.as_bytes());
        assert_eq!(q["sig"], STANDARD.encode(mac.finalize().into_bytes()));
    }

    // [spec:blobby:req:storage.sas.blob-read-link/test]
    #[test]
    fn blob_read_links_only_read_one_blob() {
        let account = account();
        let container = ContainerName::parse("speech-sme").unwrap();
        let path = BlobPath::parse("takes/čállin 1.wav").unwrap();
        let soon = Timestamp::now() + SignedDuration::from_hours(1);
        let link = account.blob_read_link(&container, &path, soon).unwrap();
        assert_eq!(
            link.url().as_str().split('?').next().unwrap(),
            "https://blobbytest.blob.core.windows.net/speech-sme/takes/%C4%8D%C3%A1llin%201.wav"
        );
        let q = query(link.url());
        assert_eq!((q["sr"].as_str(), q["sp"].as_str()), ("b", "r"));
        let string_to_sign = format!(
            "r\n\n{}\n/blob/blobbytest/speech-sme/takes/čállin 1.wav\n\n\nhttps\n2021-08-06\nb\n\n\n\n\n\n\n",
            q["se"]
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(&STANDARD.decode(KEY).unwrap()).unwrap();
        mac.update(string_to_sign.as_bytes());
        assert_eq!(q["sig"], STANDARD.encode(mac.finalize().into_bytes()));
        for expires_at in [
            Timestamp::now() - SignedDuration::from_secs(1),
            Timestamp::now() + SignedDuration::from_hours(25),
        ] {
            assert!(matches!(
                account.blob_read_link(&container, &path, expires_at),
                Err(AzureError::Lifetime)
            ));
        }
    }

    // [spec:blobby:req:storage.sas.lifetime+1/test]
    #[test]
    fn links_must_expire_soon_but_not_already() {
        let account = account();
        let container = ContainerName::parse("sme").unwrap();
        for expires_at in [
            Timestamp::now() - SignedDuration::from_secs(1),
            Timestamp::now() + SignedDuration::from_hours(25),
        ] {
            assert!(matches!(
                account.container_link(&container, Access::Read, expires_at),
                Err(AzureError::Lifetime)
            ));
            assert!(matches!(
                account.upload_link(&container, &BlobPath::parse("a.wav").unwrap(), expires_at),
                Err(AzureError::Lifetime)
            ));
        }
        assert!(
            account
                .container_link(
                    &container,
                    Access::Read,
                    Timestamp::now() + SignedDuration::from_hours(23)
                )
                .is_ok()
        );
    }

    /// The lifetime left on an account link.
    fn lifetime(url: &Url) -> SignedDuration {
        let expires_at: Timestamp = query(url)["se"].parse().unwrap();
        expires_at.duration_since(Timestamp::now())
    }

    // [spec:blobby:req:storage.sas.container-listing/test]
    #[test]
    fn container_listing_links_allow_only_listing() {
        let url = account().container_listing_link();
        let q = query(&url);
        assert_eq!(url.path(), "/");
        assert_eq!(q["comp"], "list");
        assert_eq!(
            (q["ss"].as_str(), q["srt"].as_str(), q["sp"].as_str()),
            ("b", "s", "l")
        );
        let lifetime = lifetime(&url);
        assert!(
            lifetime > SignedDuration::from_mins(14) && lifetime <= SignedDuration::from_mins(15)
        );
    }

    // [spec:blobby:req:storage.sas.container-deletion/test]
    #[test]
    fn container_deletion_links_allow_only_deleting() {
        let url = account().container_deletion_link(&ContainerName::parse("sme").unwrap());
        let q = query(&url);
        assert_eq!(url.path(), "/sme");
        assert_eq!(q["restype"], "container");
        assert_eq!(
            (q["ss"].as_str(), q["srt"].as_str(), q["sp"].as_str()),
            ("b", "c", "d")
        );
        let lifetime = lifetime(&url);
        assert!(
            lifetime > SignedDuration::from_mins(14) && lifetime <= SignedDuration::from_mins(15)
        );
    }

    // [spec:blobby:req:storage.sas.container-creation/test]
    #[test]
    fn container_creation_links_allow_only_creating_containers() {
        let url = account().container_creation_link(&ContainerName::parse("sme").unwrap());
        let q = query(&url);
        assert_eq!(q["restype"], "container");
        assert_eq!(
            (q["ss"].as_str(), q["srt"].as_str(), q["sp"].as_str()),
            ("b", "c", "c")
        );
        let expires_at: Timestamp = q["se"].parse().unwrap();
        let lifetime = expires_at.duration_since(Timestamp::now());
        assert!(
            lifetime > SignedDuration::from_mins(14) && lifetime <= SignedDuration::from_mins(15)
        );
    }
}
