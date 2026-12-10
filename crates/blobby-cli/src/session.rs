use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use jiff::Timestamp;
use secrecy::{ExposeSecret as _, SecretString};
use serde::{Deserialize, Serialize};
use url::Url;

const FILE_NAME: &str = "session.json";

// [spec:blobby:req:cli.session.file]
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("you are not signed in; run `blobby login`")]
    NotSignedIn,
    #[error("your session ended at {0}; run `blobby login`")]
    Expired(Timestamp),
    #[error("could not use {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path} does not hold a blobby session; run `blobby login`")]
    Unreadable { path: PathBuf },
    #[error("there is no configuration directory; set BLOBBY_CONFIG_DIR")]
    NoConfigDir,
}

/// The session `blobby login` stored, and the server it belongs to.
// [spec:blobby:req:cli.session.file]
#[derive(Clone)]
pub struct StoredSession {
    pub server: Url,
    pub token: SecretString,
    pub login: String,
    pub expires_at: Timestamp,
}

// [spec:blobby:req:cli.session.file]
impl fmt::Debug for StoredSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredSession")
            .field("server", &self.server.as_str())
            .field("token", &"[REDACTED]")
            .field("login", &self.login)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
struct SessionFile {
    server: Url,
    token: String,
    login: String,
    expires_at: Timestamp,
}

// [spec:blobby:def:cli]
// [spec:blobby:req:cli.session.file]
#[derive(Clone, Debug)]
pub struct SessionStore {
    dir: PathBuf,
}

impl SessionStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    // [spec:blobby:def:cli]
    pub fn locate() -> Result<Self, SessionError> {
        match std::env::var_os("BLOBBY_CONFIG_DIR") {
            Some(dir) if !dir.is_empty() => Ok(Self::new(dir.into())),
            _ => dirs::config_dir()
                .map(|dir| Self::new(dir.join("blobby")))
                .ok_or(SessionError::NoConfigDir),
        }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn io_error(&self, path: &Path) -> impl FnOnce(io::Error) -> SessionError {
        let path = path.to_owned();
        move |source| SessionError::Io { path, source }
    }

    /// The stored session, expired or not, or `None` when there is none.
    // [spec:blobby:req:cli.session.file]
    pub fn load(&self) -> Result<Option<StoredSession>, SessionError> {
        let path = self.path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(self.io_error(&path)(error)),
        };
        let file: SessionFile =
            serde_json::from_str(&text).map_err(|_| SessionError::Unreadable { path })?;
        Ok(Some(StoredSession {
            server: file.server,
            token: SecretString::from(file.token),
            login: file.login,
            expires_at: file.expires_at,
        }))
    }

    /// The stored session, refused when there is none or it has expired.
    // [spec:blobby:req:cli.session.file]
    pub fn current(&self) -> Result<StoredSession, SessionError> {
        let session = self.load()?.ok_or(SessionError::NotSignedIn)?;
        if session.expires_at <= Timestamp::now() {
            return Err(SessionError::Expired(session.expires_at));
        }
        Ok(session)
    }

    // [spec:blobby:req:cli.session.file]
    pub fn save(&self, session: &StoredSession) -> Result<(), SessionError> {
        create_private_dir(&self.dir).map_err(self.io_error(&self.dir))?;
        let text = serde_json::to_string_pretty(&SessionFile {
            server: session.server.clone(),
            token: session.token.expose_secret().to_owned(),
            login: session.login.clone(),
            expires_at: session.expires_at,
        })
        .expect("a session always serializes");
        let path = self.path();
        let partial = self
            .dir
            .join(format!(".{FILE_NAME}.{}.partial", std::process::id()));
        let written = create_private_file(&partial).and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        });
        if let Err(error) = written.and_then(|()| fs::rename(&partial, &path)) {
            let _ = fs::remove_file(&partial);
            return Err(self.io_error(&path)(error));
        }
        Ok(())
    }

    /// Removes the session file, answering whether there was one.
    // [spec:blobby:req:cli.logout]
    pub fn remove(&self) -> Result<bool, SessionError> {
        let path = self.path();
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(self.io_error(&path)(error)),
        }
    }
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Creates `path` readable only by its owner from the first byte, never widening an existing file.
fn create_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    fn session(expires_in: SignedDuration) -> StoredSession {
        StoredSession {
            server: Url::parse("https://blobby.example.org/").unwrap(),
            token: SecretString::from("trapezia_session.v1.secret"),
            login: "octocat".to_owned(),
            expires_at: Timestamp::now() + expires_in,
        }
    }

    // [spec:blobby:req:cli.session.file/test]
    #[test]
    fn sessions_are_saved_privately_and_read_back() {
        let root = tempfile::tempdir().unwrap();
        let store = SessionStore::new(root.path().join("config").join("blobby"));
        assert!(matches!(store.current(), Err(SessionError::NotSignedIn)));

        let saved = session(SignedDuration::from_hours(1));
        store.save(&saved).unwrap();
        store.save(&saved).unwrap();
        let loaded = store.current().unwrap();
        assert_eq!(loaded.server, saved.server);
        assert_eq!(loaded.token.expose_secret(), "trapezia_session.v1.secret");
        assert_eq!(loaded.login, "octocat");
        assert_eq!(loaded.expires_at, saved.expires_at);
        assert!(!format!("{loaded:?}").contains("secret"));
        let entries: Vec<_> = fs::read_dir(root.path().join("config").join("blobby"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, [FILE_NAME], "no partial file is left behind");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&store.path()), 0o600);
            assert_eq!(mode(&root.path().join("config").join("blobby")), 0o700);
        }

        assert!(store.remove().unwrap());
        assert!(!store.remove().unwrap());
    }

    // [spec:blobby:req:cli.session.file/test]
    #[test]
    fn expired_or_damaged_sessions_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let store = SessionStore::new(root.path().to_owned());
        store.save(&session(SignedDuration::from_secs(-1))).unwrap();
        assert!(matches!(store.current(), Err(SessionError::Expired(_))));
        assert!(store.load().unwrap().is_some());

        fs::write(store.path(), "{\"token\": 7}").unwrap();
        assert!(matches!(
            store.current(),
            Err(SessionError::Unreadable { .. })
        ));
    }
}
