use std::{
    collections::HashSet,
    fmt, fs, io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
};

use blobby_azure::{Account, ContainerName};
use blobby_core::StoreName;
use jiff::SignedDuration;
use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;
use url::{Host, Url};

const MAX_LINK_LIFETIME_MINUTES: i64 = 24 * 60;
const MAX_GITHUB_NAME_BYTES: usize = 100;

// [spec:blobby:def:config]
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("{path} is not valid configuration: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("the secret for {field} could not be read from {path}")]
    Secret { field: &'static str, path: PathBuf },
    #[error("{field} is invalid: {reason}")]
    Invalid { field: String, reason: String },
}

fn invalid(field: impl Into<String>, reason: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        field: field.into(),
        reason: reason.into(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    listen: SocketAddr,
    public_url: Url,
    link_lifetime_minutes: i64,
    database_url_file: PathBuf,
    azure: RawAzure,
    github: RawGitHub,
    stores: Vec<RawStore>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAzure {
    account: String,
    key_file: PathBuf,
    #[serde(default)]
    endpoint: Option<Url>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGitHub {
    client_id: String,
    client_secret_file: PathBuf,
    private_key_file: PathBuf,
    installation_id: u64,
    org: String,
    admin_team: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStore {
    name: String,
    container: String,
    team: String,
}

// [spec:blobby:def:config]
pub struct GitHubSettings {
    pub client_id: String,
    pub client_secret: SecretString,
    pub private_key_pem: SecretString,
    pub installation_id: u64,
    pub org: String,
    pub admin_team: String,
}

/// One language's store: the container it lives in and the GitHub team allowed to use it.
// [spec:blobby:def:config]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreConfig {
    pub name: StoreName,
    pub container: ContainerName,
    pub team: String,
}

// [spec:blobby:def:config]
pub struct Config {
    pub listen: SocketAddr,
    pub public_url: Url,
    pub link_lifetime: SignedDuration,
    pub database_url: SecretString,
    pub azure: Account,
    pub github: GitHubSettings,
    pub stores: Vec<StoreConfig>,
}

// [spec:blobby:req:config.secrets]
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("listen", &self.listen)
            .field("public_url", &self.public_url.as_str())
            .field("link_lifetime", &self.link_lifetime)
            .field("database_url", &"[REDACTED]")
            .field("azure", &self.azure)
            .field("github.client_id", &self.github.client_id)
            .field("github.client_secret", &"[REDACTED]")
            .field("github.private_key_pem", &"[REDACTED]")
            .field("github.installation_id", &self.github.installation_id)
            .field("github.org", &self.github.org)
            .field("github.admin_team", &self.github.admin_team)
            .field("stores", &self.stores)
            .finish()
    }
}

/// Reads a secret from `path`, resolved against the configuration's directory, removing one
/// trailing newline, which editors and `echo` add.
// [spec:blobby:req:config.secrets]
fn read_secret(base: &Path, field: &'static str, path: &Path) -> Result<SecretString, ConfigError> {
    let path = base.join(path);
    let refused = || ConfigError::Secret {
        field,
        path: path.clone(),
    };
    let mut value = fs::read_to_string(&path).map_err(|_| refused())?;
    if value.ends_with('\n') {
        value.pop();
        if value.ends_with('\r') {
            value.pop();
        }
    }
    if value.is_empty() {
        return Err(refused());
    }
    Ok(SecretString::from(value))
}

// [spec:blobby:req:config.validation]
fn is_github_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_GITHUB_NAME_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

// [spec:blobby:req:config.validation]
fn is_public_url(url: &Url) -> bool {
    match (url.scheme(), url.host()) {
        ("https", Some(_)) => true,
        ("http", Some(Host::Domain(domain))) => domain == "localhost",
        ("http", Some(Host::Ipv4(address))) => IpAddr::V4(address).is_loopback(),
        ("http", Some(Host::Ipv6(address))) => IpAddr::V6(address).is_loopback(),
        _ => false,
    }
}

// [spec:blobby:req:config.validation]
fn validate_stores(raw: Vec<RawStore>) -> Result<Vec<StoreConfig>, ConfigError> {
    if raw.is_empty() {
        return Err(invalid("stores", "at least one store is required"));
    }
    let mut names = HashSet::new();
    let mut containers = HashSet::new();
    raw.into_iter()
        .enumerate()
        .map(|(index, store)| {
            let field = |key: &str| format!("stores[{index}].{key}");
            let name = StoreName::parse(&store.name)
                .map_err(|error| invalid(field("name"), error.to_string()))?;
            let container = ContainerName::parse(&store.container)
                .map_err(|error| invalid(field("container"), error.to_string()))?;
            if !is_github_name(&store.team) {
                return Err(invalid(field("team"), "not a GitHub team slug"));
            }
            if !names.insert(name.clone()) {
                return Err(invalid(field("name"), "another store has this name"));
            }
            if !containers.insert(container.clone()) {
                return Err(invalid(
                    field("container"),
                    "another store uses this container",
                ));
            }
            Ok(StoreConfig {
                name,
                container,
                team: store.team,
            })
        })
        .collect()
}

impl Config {
    // [spec:blobby:def:config]
    // [spec:blobby:req:config.secrets]
    // [spec:blobby:req:config.validation]
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        let raw: RawConfig = serde_styx::from_str(&text).map_err(|error| ConfigError::Parse {
            path: path.to_owned(),
            message: error.to_string(),
        })?;
        let base = path.parent().unwrap_or(Path::new("."));

        if !is_public_url(&raw.public_url) {
            return Err(invalid(
                "public_url",
                "must be https, or plain http to a loopback address",
            ));
        }
        if !(1..=MAX_LINK_LIFETIME_MINUTES).contains(&raw.link_lifetime_minutes) {
            return Err(invalid("link_lifetime_minutes", "must be 1 to 1440"));
        }
        if raw.github.client_id.is_empty() {
            return Err(invalid("github.client_id", "must not be empty"));
        }
        if raw.github.installation_id == 0 {
            return Err(invalid("github.installation_id", "must not be 0"));
        }
        for (field, value) in [
            ("github.org", &raw.github.org),
            ("github.admin_team", &raw.github.admin_team),
        ] {
            if !is_github_name(value) {
                return Err(invalid(field, "not a GitHub organization or team slug"));
            }
        }
        let stores = validate_stores(raw.stores)?;

        let key = read_secret(base, "azure.key_file", &raw.azure.key_file)?;
        let azure = Account::new(&raw.azure.account, key.expose_secret(), raw.azure.endpoint)
            .map_err(|error| invalid("azure", error.to_string()))?;

        Ok(Self {
            listen: raw.listen,
            public_url: raw.public_url,
            link_lifetime: SignedDuration::from_mins(raw.link_lifetime_minutes),
            database_url: read_secret(base, "database_url_file", &raw.database_url_file)?,
            azure,
            github: GitHubSettings {
                client_id: raw.github.client_id,
                client_secret: read_secret(
                    base,
                    "github.client_secret_file",
                    &raw.github.client_secret_file,
                )?,
                private_key_pem: read_secret(
                    base,
                    "github.private_key_file",
                    &raw.github.private_key_file,
                )?,
                installation_id: raw.github.installation_id,
                org: raw.github.org,
                admin_team: raw.github.admin_team,
            },
            stores,
        })
    }

    pub fn store(&self, name: &StoreName) -> Option<&StoreConfig> {
        self.stores.iter().find(|store| &store.name == name)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    const AZURE_KEY: &str =
        "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

    const VALID: &str = r#"
listen 127.0.0.1:8080
public_url https://blobby.example.org
link_lifetime_minutes 60
database_url_file secrets/database-url
azure {
    account blobbyspeech
    key_file secrets/azure-key
}
github {
    client_id Iv23liExample
    client_secret_file secrets/github-client-secret
    private_key_file secrets/github-app.pem
    installation_id 12345
    org giellalt
    admin_team speech-admins
}
stores (
    {name sme, container speech-sme, team speech-sme}
    {name smj, container speech-smj, team speech-smj}
)
"#;

    fn fixture(config: &str) -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("secrets")).unwrap();
        for (name, value) in [
            ("database-url", "postgresql://blobby:hunter2@db/blobby\n"),
            ("azure-key", AZURE_KEY),
            ("github-client-secret", "client-secret-value\r\n"),
            ("github-app.pem", "-----BEGIN RSA PRIVATE KEY-----\n...\n"),
        ] {
            fs::write(dir.path().join("secrets").join(name), value).unwrap();
        }
        let path = dir.path().join("blobby.styx");
        fs::write(&path, config).unwrap();
        (dir, path)
    }

    fn load(config: &str) -> Result<Config, ConfigError> {
        let (_dir, path) = fixture(config);
        Config::load(&path)
    }

    fn invalid_field(config: &str) -> String {
        match load(config) {
            Err(ConfigError::Invalid { field, .. }) => field,
            other => panic!("expected an invalid field, got {other:?}"),
        }
    }

    // [spec:blobby:def:config/test]
    // [spec:blobby:req:config.secrets/test]
    #[test]
    fn loads_a_valid_configuration_and_its_secrets() {
        let config = load(VALID).unwrap();
        assert_eq!(config.listen.port(), 8080);
        assert_eq!(config.link_lifetime, SignedDuration::from_mins(60));
        assert_eq!(
            config.database_url.expose_secret(),
            "postgresql://blobby:hunter2@db/blobby"
        );
        assert_eq!(
            config.github.client_secret.expose_secret(),
            "client-secret-value"
        );
        assert_eq!(config.azure.name(), "blobbyspeech");
        assert_eq!(config.stores.len(), 2);
        let sme = config.store(&StoreName::parse("sme").unwrap()).unwrap();
        assert_eq!(sme.container.as_str(), "speech-sme");
        assert_eq!(sme.team, "speech-sme");

        let rendered = format!("{config:?}");
        for secret in ["hunter2", "client-secret-value", "BEGIN RSA", AZURE_KEY] {
            assert!(!rendered.contains(secret), "{secret} leaked");
        }
    }

    // [spec:blobby:req:config.secrets/test]
    #[test]
    fn missing_or_empty_secrets_name_their_field() {
        let (dir, path) = fixture(VALID);
        fs::write(dir.path().join("secrets/github-client-secret"), "\n").unwrap();
        assert!(matches!(
            Config::load(&path),
            Err(ConfigError::Secret {
                field: "github.client_secret_file",
                ..
            })
        ));
        fs::remove_file(dir.path().join("secrets/azure-key")).unwrap();
        assert!(matches!(
            Config::load(&path),
            Err(ConfigError::Secret {
                field: "azure.key_file",
                ..
            })
        ));
    }

    // [spec:blobby:req:config.validation/test]
    #[test]
    fn invalid_settings_name_their_field() {
        for (from, to, field) in [
            ("name sme,", "name Sme,", "stores[0].name"),
            (
                "container speech-smj",
                "container speech-sme",
                "stores[1].container",
            ),
            ("name smj,", "name sme,", "stores[1].name"),
            (
                "container speech-sme",
                "container speech_sme",
                "stores[0].container",
            ),
            ("team speech-sme}", "team speech/sme}", "stores[0].team"),
            ("org giellalt", "org giella/lt", "github.org"),
            (
                "admin_team speech-admins",
                "admin_team \"\"",
                "github.admin_team",
            ),
            (
                "link_lifetime_minutes 60",
                "link_lifetime_minutes 0",
                "link_lifetime_minutes",
            ),
            (
                "link_lifetime_minutes 60",
                "link_lifetime_minutes 1441",
                "link_lifetime_minutes",
            ),
            (
                "https://blobby.example.org",
                "http://blobby.example.org",
                "public_url",
            ),
            ("account blobbyspeech", "account Blobby", "azure"),
            (
                "installation_id 12345",
                "installation_id 0",
                "github.installation_id",
            ),
            (
                "client_id Iv23liExample",
                "client_id \"\"",
                "github.client_id",
            ),
        ] {
            assert!(VALID.contains(from), "{from}");
            assert_eq!(invalid_field(&VALID.replace(from, to)), field, "{to}");
        }
        let start = VALID.find("stores (").unwrap();
        assert_eq!(
            invalid_field(&format!("{}stores ()\n", &VALID[..start])),
            "stores"
        );
    }

    // [spec:blobby:req:config.validation/test]
    #[test]
    fn loopback_http_is_allowed_for_local_development() {
        let local = VALID
            .replace("https://blobby.example.org", "http://127.0.0.1:8080")
            .replace(
                "key_file secrets/azure-key",
                "key_file secrets/azure-key\n    endpoint http://127.0.0.1:10000/devstoreaccount1",
            );
        let config = load(&local).unwrap();
        assert_eq!(config.public_url.as_str(), "http://127.0.0.1:8080/");
    }

    #[test]
    fn unknown_keys_are_refused() {
        assert!(matches!(
            load(&format!("{VALID}\nunexpected true\n")),
            Err(ConfigError::Parse { .. })
        ));
    }

    // [spec:blobby:def:config/test]
    #[test]
    fn the_example_configuration_parses() {
        let raw: RawConfig =
            serde_styx::from_str(include_str!("../../../blobby.example.styx")).unwrap();
        assert!(is_public_url(&raw.public_url));
        assert_eq!(validate_stores(raw.stores).unwrap().len(), 3);
    }
}
