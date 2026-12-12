//! The blobby command: sign in through GitHub and move speech data in and out of stores.

pub mod client;
pub mod device;
pub mod manifest;
pub mod report;
pub mod session;
pub mod store;
pub mod transfer;
pub mod upload;

use std::io::Write;

use blobby_core::{
    BlobPath,
    api::{ErrorCode, is_public_url},
};
use url::Url;

use crate::{
    client::{Client, ClientError},
    device::{DeviceError, DeviceFlow},
    session::{SessionError, SessionStore, StoredSession},
};

// [spec:blobby:def:cli]
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("name the server with --server or BLOBBY_SERVER")]
    NoServer,
    #[error("{0} is not https; blobby only speaks plain http to this machine")]
    NotPublic(String),
    #[error("you are signed in to {signed_in}, not {asked}; run `blobby login --server {asked}`")]
    OtherServer { signed_in: String, asked: String },
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Device(#[from] DeviceError),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("could not write to the terminal: {0}")]
    Output(#[from] std::io::Error),
    #[error("the blobby server sent a link that names no container")]
    NoContainer,
    #[error("nothing is stored at {0}")]
    NothingAt(BlobPath),
    #[error(transparent)]
    Blob(#[from] blobby_azure::BlobError),
    #[error("could not read {}: {source}", path.display())]
    Local {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("{} cannot be named in a store: blobby paths are UTF-8, at most 64 segments and 1,024 bytes, with no `\\` or control characters", .0.display())]
    Unnamable(std::path::PathBuf),
    #[error("{} and {} would both be uploaded as {path}", first.display(), second.display())]
    SamePath {
        path: BlobPath,
        first: std::path::PathBuf,
        second: std::path::PathBuf,
    },
    #[error("cannot pin the store: {0}")]
    Unpinnable(String),
    #[error("not a blobby manifest: {0}")]
    Manifest(#[from] blobby_core::manifest::ManifestError),
    #[error("{failed} of {total} files failed")]
    Incomplete { failed: usize, total: usize },
    #[error("could not delete {path}")]
    Delete {
        path: BlobPath,
        #[source]
        source: ClientError,
    },
    #[error("{0} still holds files, which must be deleted with `blobby rm` first")]
    StoreNotEmpty(blobby_core::StoreName),
}

fn public(url: Url) -> Result<Url, CliError> {
    if is_public_url(&url) {
        Ok(url)
    } else {
        Err(CliError::NotPublic(url.into()))
    }
}

/// The server `blobby login` signs in to: the one asked for, or else the stored session's.
// [spec:blobby:req:cli.server]
pub fn login_server(stored: Option<&StoredSession>, asked: Option<Url>) -> Result<Url, CliError> {
    let server = asked
        .or_else(|| stored.map(|session| session.server.clone()))
        .ok_or(CliError::NoServer)?;
    public(server)
}

/// The stored session other subcommands act as, which must belong to the server asked for.
// [spec:blobby:req:cli.server]
pub fn session_for(sessions: &SessionStore, asked: Option<Url>) -> Result<StoredSession, CliError> {
    let session = sessions.current()?;
    if let Some(asked) = asked
        && asked != session.server
    {
        return Err(CliError::OtherServer {
            signed_in: session.server.into(),
            asked: asked.into(),
        });
    }
    public(session.server.clone())?;
    Ok(session)
}

/// The stored session, and a client that calls its server as it.
pub struct SignedIn {
    pub session: StoredSession,
    pub client: Client,
}

// [spec:blobby:req:cli.server]
// [spec:blobby:req:cli.session.file]
pub fn signed_in(
    http: &reqwest::Client,
    sessions: &SessionStore,
    asked: Option<Url>,
) -> Result<SignedIn, CliError> {
    let session = session_for(sessions, asked)?;
    let client =
        Client::new(http.clone(), session.server.clone()).with_session(session.token.clone());
    Ok(SignedIn { session, client })
}

// [spec:blobby:req:cli.login.device]
// [spec:blobby:req:cli.login.exchange]
pub async fn login(
    http: &reqwest::Client,
    sessions: &SessionStore,
    asked: Option<Url>,
    out: &mut impl Write,
) -> Result<StoredSession, CliError> {
    let server = login_server(sessions.load().ok().flatten().as_ref(), asked)?;
    let client = Client::new(http.clone(), server.clone());
    let info = client.info().await?;
    let flow = DeviceFlow::new(http.clone(), info.github_url, info.github_client_id);
    let code = flow.start().await?;
    writeln!(
        out,
        "To sign in to {server}, open {} and enter the code {}",
        code.verification_uri, code.user_code
    )?;
    out.flush()?;
    let github_token = flow.wait(&code).await?;
    let response = client.sign_in(&github_token).await?;
    let session = StoredSession {
        server,
        token: response.token.into(),
        login: response.login,
        expires_at: response.expires_at,
    };
    sessions.save(&session)?;
    writeln!(
        out,
        "Signed in to {} as {} until {}",
        session.server, session.login, session.expires_at
    )?;
    Ok(session)
}

// [spec:blobby:req:cli.logout]
pub async fn logout(
    http: &reqwest::Client,
    sessions: &SessionStore,
    asked: Option<Url>,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let SignedIn { session, client } = match signed_in(http, sessions, asked) {
        Ok(signed_in) => signed_in,
        Err(CliError::Session(SessionError::NotSignedIn)) => {
            writeln!(out, "You are not signed in")?;
            return Ok(());
        }
        Err(CliError::Session(SessionError::Expired(_) | SessionError::Unreadable { .. })) => {
            sessions.remove()?;
            writeln!(out, "Signed out")?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    match client.sign_out().await {
        Ok(()) => {}
        Err(error) if error.code() == Some(ErrorCode::Unauthorized) => {}
        Err(ClientError::Http(error)) => {
            sessions.remove()?;
            writeln!(
                out,
                "Could not reach {} ({error}). Removed the session from this computer; it stays valid on the server until {}.",
                session.server, session.expires_at
            )?;
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    }
    sessions.remove()?;
    writeln!(out, "Signed out of {}", session.server)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use secrecy::SecretString;

    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn stored(server: &str) -> StoredSession {
        StoredSession {
            server: url(server),
            token: SecretString::from("trapezia_session.v1.x"),
            login: "octocat".to_owned(),
            expires_at: Timestamp::now() + SignedDuration::from_hours(1),
        }
    }

    // [spec:blobby:req:cli.server/test]
    #[test]
    fn login_uses_the_flag_then_the_stored_server() {
        let home = stored("https://blobby.example.org/");
        assert!(matches!(login_server(None, None), Err(CliError::NoServer)));
        assert_eq!(
            login_server(Some(&home), None).unwrap(),
            url("https://blobby.example.org/")
        );
        assert_eq!(
            login_server(Some(&home), Some(url("https://other.example.org"))).unwrap(),
            url("https://other.example.org/")
        );
        assert!(matches!(
            login_server(None, Some(url("http://blobby.example.org/"))),
            Err(CliError::NotPublic(_))
        ));
    }

    // [spec:blobby:req:cli.server/test]
    #[test]
    fn other_commands_stay_on_the_signed_in_server() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionStore::new(dir.path().to_owned());
        assert!(matches!(
            session_for(&sessions, None),
            Err(CliError::Session(SessionError::NotSignedIn))
        ));
        sessions
            .save(&stored("https://blobby.example.org/"))
            .unwrap();
        assert!(session_for(&sessions, None).is_ok());
        assert!(session_for(&sessions, Some(url("https://blobby.example.org"))).is_ok());
        assert!(matches!(
            session_for(&sessions, Some(url("https://other.example.org/"))),
            Err(CliError::OtherServer { .. })
        ));

        sessions
            .save(&stored("http://blobby.example.org/"))
            .unwrap();
        assert!(matches!(
            session_for(&sessions, None),
            Err(CliError::NotPublic(_))
        ));
    }
}
