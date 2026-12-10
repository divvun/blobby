use std::{future::Future, sync::Arc};

use blobby_core::api::SessionResponse;
use chrono::{DateTime, Duration, Utc};
use jiff::Timestamp;
use pgorm::DatabasePool;
use serde::{Deserialize, Serialize};
use trapezia::{
    appauth::Clock,
    github::{
        Error as GitHubError, GitHubIdentityStore as _, GitHubOAuth, GitHubUser, GitHubUserId,
        IdentityError, LoginBinding, LoginFlowStore, PgGitHubIdentities,
    },
    session::{PgSessions, SessionBackend as _, SessionId},
    user::{PgUsers, UserId},
    username::ascii::AsciiUsername,
    web::session::SessionToken,
};
use url::Url;

use crate::permissions::{MembershipSource, TeamPermissions};

pub const SESSION_LIFETIME: Duration = Duration::days(30);

/// What a session remembers about who signed in.
// [spec:blobby:def:login]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionData {
    pub user_id: UserId,
    pub github_user_id: GitHubUserId,
    pub login: String,
}

pub type Sessions = PgSessions<SessionData>;

// [spec:blobby:def:login]
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error("GitHub does not vouch for this token as issued to blobby")]
    InvalidToken,
    #[error("this GitHub account may not use any blobby store")]
    NoStores,
    #[error("the GitHub login is already the name of another blobby user")]
    UsernameTaken,
    #[error("login is unavailable")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Logs `error` for operators, who need the cause that the caller is not shown.
fn unavailable(error: impl std::error::Error + Send + Sync + 'static) -> LoginError {
    tracing::warn!(target: "blobby::login", error = %error, "login dependency failed");
    LoginError::Unavailable(Box::new(error))
}

/// Confirms a GitHub token was issued to blobby's GitHub App and says whose it is.
// [spec:blobby:def:login]
pub trait TokenVerifier: Send + Sync {
    fn verify(&self, token: &str) -> impl Future<Output = Result<GitHubUser, LoginError>> + Send;
}

// [spec:blobby:def:login]
// [spec:blobby:req:login.exchange]
impl<S, C> TokenVerifier for GitHubOAuth<S, C>
where
    S: LoginFlowStore,
    C: Clock,
{
    async fn verify(&self, token: &str) -> Result<GitHubUser, LoginError> {
        match self.verify_access_token(token).await {
            Ok(user) => Ok(user),
            Err(GitHubError::InvalidToken) => Err(LoginError::InvalidToken),
            Err(error) => Err(unavailable(error)),
        }
    }
}

/// GitHub's login for browsers, which redirects to GitHub and back with a code.
// [spec:blobby:def:web]
pub trait BrowserLogin: Send + Sync {
    /// The GitHub address to send the browser to, for a login bound to `binding`.
    fn start(
        &self,
        binding: &LoginBinding,
        context: Option<String>,
    ) -> impl Future<Output = Result<Url, LoginError>> + Send;

    /// The GitHub user the login was for, and the context it started with.
    fn finish(
        &self,
        state: &str,
        code: &str,
        binding: &LoginBinding,
    ) -> impl Future<Output = Result<(GitHubUser, Option<String>), LoginError>> + Send;
}

// [spec:blobby:def:web]
// [spec:blobby:req:web.login.start]
// [spec:blobby:req:web.login.finish]
impl<S, C> BrowserLogin for GitHubOAuth<S, C>
where
    S: LoginFlowStore,
    C: Clock,
{
    async fn start(
        &self,
        binding: &LoginBinding,
        context: Option<String>,
    ) -> Result<Url, LoginError> {
        self.start_login(binding, context)
            .await
            .map(|start| start.authorize_url)
            .map_err(unavailable)
    }

    async fn finish(
        &self,
        state: &str,
        code: &str,
        binding: &LoginBinding,
    ) -> Result<(GitHubUser, Option<String>), LoginError> {
        match self.finish_login(state, code, binding).await {
            Ok(login) => Ok((login.user, login.context)),
            Err(GitHubError::LoginFailed) => Err(LoginError::InvalidToken),
            Err(error) => Err(unavailable(error)),
        }
    }
}

// [spec:blobby:def:login]
pub struct Login<V, M> {
    pub(crate) verifier: V,
    permissions: Arc<TeamPermissions<M>>,
    users: PgUsers<AsciiUsername>,
    identities: PgGitHubIdentities,
    sessions: Arc<Sessions>,
}

fn to_timestamp(at: DateTime<Utc>) -> Timestamp {
    Timestamp::new(at.timestamp(), at.timestamp_subsec_nanos() as i32)
        .expect("a session expiry is within jiff's range")
}

impl<V: TokenVerifier, M: MembershipSource> Login<V, M> {
    pub fn new(
        verifier: V,
        permissions: Arc<TeamPermissions<M>>,
        pool: DatabasePool,
        sessions: Arc<Sessions>,
    ) -> Self {
        Self {
            verifier,
            permissions,
            users: PgUsers::new(pool.clone(), "users"),
            identities: PgGitHubIdentities::new(pool, "github_identities"),
            sessions,
        }
    }

    /// The user linked to `github_user`, provisioning one when this is their first login.
    // [spec:blobby:req:login.exchange]
    async fn user_for(&self, github_user: &GitHubUser) -> Result<UserId, LoginError> {
        let now = Utc::now();
        if let Some(identity) = self
            .identities
            .find_by_github_id(github_user.id)
            .await
            .map_err(unavailable)?
        {
            self.identities
                .record_login(github_user.id, &github_user.login, now)
                .await
                .map_err(unavailable)?;
            return Ok(identity.user_id);
        }
        match self
            .identities
            .provision_user(&self.users, github_user, now)
            .await
        {
            Ok(user) => Ok(user.id),
            Err(IdentityError::UsernameTaken) => Err(LoginError::UsernameTaken),
            Err(IdentityError::AlreadyLinked) => self
                .identities
                .find_by_github_id(github_user.id)
                .await
                .map_err(unavailable)?
                .map(|identity| identity.user_id)
                .ok_or_else(|| unavailable(IdentityError::AlreadyLinked)),
            Err(error) => Err(unavailable(error)),
        }
    }

    // [spec:blobby:req:login.exchange]
    pub async fn exchange(&self, github_token: &str) -> Result<SessionResponse, LoginError> {
        let github_user = self.verifier.verify(github_token).await?;
        self.sign_in(github_user).await
    }

    /// A new session for `github_user`, who must be allowed to use some store.
    // [spec:blobby:req:login.exchange]
    // [spec:blobby:req:web.login.finish]
    async fn sign_in(&self, github_user: GitHubUser) -> Result<SessionResponse, LoginError> {
        let stores = self
            .permissions
            .stores(&github_user.login)
            .await
            .map_err(unavailable)?;
        if stores.is_empty() {
            tracing::info!(target: "blobby::audit", event = "login_refused", github_user_id = github_user.id.get(), login = %github_user.login);
            return Err(LoginError::NoStores);
        }

        let user_id = self.user_for(&github_user).await?;
        let expires_at = Utc::now() + SESSION_LIFETIME;
        let session = self
            .sessions
            .new_session(
                SessionData {
                    user_id,
                    github_user_id: github_user.id,
                    login: github_user.login.clone(),
                },
                expires_at,
            )
            .await
            .map_err(unavailable)?;
        tracing::info!(target: "blobby::audit", event = "login", github_user_id = github_user.id.get(), login = %github_user.login);
        Ok(SessionResponse {
            token: SessionToken::new(session.id).expose_secret().to_owned(),
            login: github_user.login,
            expires_at: to_timestamp(expires_at),
        })
    }

    /// Finishes a browser login, answering the new session and the context the login began with.
    // [spec:blobby:req:web.login.finish]
    pub async fn finish_browser(
        &self,
        state: &str,
        code: &str,
        binding: &LoginBinding,
    ) -> Result<(SessionResponse, Option<String>), LoginError>
    where
        V: BrowserLogin,
    {
        let (github_user, context) = self.verifier.finish(state, code, binding).await?;
        Ok((self.sign_in(github_user).await?, context))
    }

    // [spec:blobby:req:login.logout]
    pub async fn logout(&self, session: SessionId) -> Result<(), LoginError> {
        self.sessions.expire(session).await.map_err(unavailable)
    }
}
