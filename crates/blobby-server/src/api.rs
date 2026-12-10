use std::{future::Future, sync::Arc};

use blobby_azure::{Access, Account, Blobs, StoreLink};
use blobby_core::{
    BlobPath,
    api::{
        ApiError, ErrorCode, LinkResponse, ServerInfo, SessionRequest, SessionResponse, StoreList,
        UploadRequest,
    },
};
use jiff::{SignedDuration, Timestamp};
use poem::{Endpoint, Request, Response, Route, delete, get, http::StatusCode, post};
use serde::{Serialize, de::DeserializeOwned};
use trapezia::{
    session::{SessionBackend as _, SessionId},
    web::session::{CurrentSession, SessionToken},
};
use url::Url;

use crate::{
    audit::{Action, Audit},
    config::StoreConfig,
    login::{Login, LoginError, SessionData, Sessions, TokenVerifier},
    permissions::{MembershipSource, Permissions, TeamPermissions},
};

const MAX_BODY_BYTES: usize = 64 * 1024;
pub(crate) const OWN_LINK_LIFETIME: SignedDuration = SignedDuration::from_mins(5);

pub(crate) type Session = trapezia::session::postgres::Session<SessionData>;

// [spec:blobby:def:http]
pub struct AppState<V, M> {
    pub login: Login<V, M>,
    pub permissions: Arc<TeamPermissions<M>>,
    pub sessions: Arc<Sessions>,
    pub account: Account,
    pub stores: Vec<StoreConfig>,
    pub link_lifetime: SignedDuration,
    pub audit: Audit,
    pub info: ServerInfo,
    pub blobs: Blobs,
    pub public_url: Url,
}

// [spec:blobby:def:http]
fn failure(code: ErrorCode, message: impl Into<String>) -> poem::Error {
    let status = match code {
        ErrorCode::BadRequest => StatusCode::BAD_REQUEST,
        ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorCode::Forbidden => StatusCode::FORBIDDEN,
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::Conflict => StatusCode::CONFLICT,
        ErrorCode::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
    };
    let body = serde_json::to_string(&ApiError {
        code,
        message: message.into(),
    })
    .expect("an ApiError always serializes");
    poem::Error::from_response(
        Response::builder()
            .status(status)
            .content_type("application/json")
            .body(body),
    )
}

/// Logs the cause, which the caller is not shown.
fn unavailable(error: impl std::fmt::Display) -> poem::Error {
    tracing::warn!(target: "blobby::api", error = %error, "a dependency failed");
    failure(
        ErrorCode::Unavailable,
        "blobby is unavailable; try again shortly",
    )
}

fn json(value: &impl Serialize) -> Response {
    Response::builder()
        .content_type("application/json")
        .body(serde_json::to_vec(value).expect("API responses always serialize"))
}

async fn body<T: DeserializeOwned>(request: &mut Request) -> poem::Result<T> {
    let bytes = request
        .take_body()
        .into_bytes_limit(MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            failure(
                ErrorCode::BadRequest,
                "the request body is missing or too large",
            )
        })?;
    serde_json::from_slice(&bytes)
        .map_err(|error| failure(ErrorCode::BadRequest, error.to_string()))
}

// [spec:blobby:req:http.auth]
pub(crate) fn caller(request: &Request) -> poem::Result<Session> {
    request
        .extensions()
        .get::<CurrentSession<Session>>()
        .map(|current| current.0.clone())
        .ok_or_else(|| failure(ErrorCode::Unauthorized, "sign in with `blobby login`"))
}

impl<V: TokenVerifier, M: MembershipSource> AppState<V, M> {
    // [spec:blobby:req:http.links]
    // [spec:blobby:req:http.uploads]
    fn store(&self, request: &Request) -> poem::Result<&StoreConfig> {
        let raw = request.raw_path_param("store").unwrap_or_default();
        let name = blobby_core::StoreName::parse(raw)
            .map_err(|error| failure(ErrorCode::BadRequest, error.to_string()))?;
        self.configured(&name)
            .ok_or_else(|| failure(ErrorCode::NotFound, format!("there is no store {name}")))
    }

    pub(crate) fn configured(&self, name: &blobby_core::StoreName) -> Option<&StoreConfig> {
        self.stores.iter().find(|store| &store.name == name)
    }

    async fn permissions(
        &self,
        session: &Session,
        store: &StoreConfig,
    ) -> poem::Result<Permissions> {
        self.permissions
            .permissions(&session.data.login, &store.name)
            .await
            .map_err(unavailable)
    }

    // [spec:blobby:req:http.audit]
    async fn audit(
        &self,
        who: &SessionData,
        action: Action,
        store: Option<&StoreConfig>,
        path: Option<&BlobPath>,
    ) -> poem::Result<()> {
        self.audit
            .record(who, action, store.map(|store| &store.name), path)
            .await
            .map_err(unavailable)
    }

    /// Writes the audit row for the login that issued `response`, answering its session's id.
    // [spec:blobby:req:http.audit]
    // [spec:blobby:req:web.login.finish]
    pub(crate) async fn record_login(
        &self,
        response: &SessionResponse,
    ) -> Result<SessionId, Box<dyn std::error::Error + Send + Sync>> {
        let id = SessionToken::parse(&response.token).ok_or("login issued a malformed token")?;
        let session = self.sessions.session(id, None).await?;
        self.audit
            .record(&session.data, Action::Login, None, None)
            .await?;
        Ok(id)
    }

    fn link_expiry(&self) -> Timestamp {
        Timestamp::now() + self.link_lifetime
    }

    /// A short link for the server's own calls to storage, never handed to a caller.
    fn own_link(&self, store: &StoreConfig, access: Access) -> poem::Result<StoreLink> {
        self.account
            .container_link(
                &store.container,
                access,
                Timestamp::now() + OWN_LINK_LIFETIME,
            )
            .map_err(unavailable)
    }

    async fn holds(&self, store: &StoreConfig, path: &BlobPath) -> poem::Result<bool> {
        let read = self.own_link(store, Access::Read)?;
        Ok(self
            .blobs
            .properties(read.url(), path)
            .await
            .map_err(unavailable)?
            .is_some())
    }
}

async fn info<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    _request: Request,
) -> poem::Result<Response> {
    Ok(json(&state.info))
}

// [spec:blobby:req:http.session]
// [spec:blobby:req:http.audit]
async fn sign_in<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    mut request: Request,
) -> poem::Result<Response> {
    let asked: SessionRequest = body(&mut request).await?;
    let response = match state.login.exchange(&asked.github_token).await {
        Ok(response) => response,
        Err(LoginError::InvalidToken) => {
            return Err(failure(
                ErrorCode::Unauthorized,
                LoginError::InvalidToken.to_string(),
            ));
        }
        Err(LoginError::NoStores) => {
            return Err(failure(
                ErrorCode::Forbidden,
                LoginError::NoStores.to_string(),
            ));
        }
        Err(LoginError::UsernameTaken) => {
            return Err(failure(
                ErrorCode::Conflict,
                LoginError::UsernameTaken.to_string(),
            ));
        }
        Err(error @ LoginError::Unavailable(_)) => return Err(unavailable(error)),
    };
    state.record_login(&response).await.map_err(unavailable)?;
    Ok(json(&response))
}

// [spec:blobby:req:http.session]
async fn sign_out<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    state.login.logout(session.id).await.map_err(unavailable)?;
    Ok(Response::builder().status(StatusCode::NO_CONTENT).finish())
}

// [spec:blobby:req:http.stores]
async fn stores<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let stores = state
        .permissions
        .stores(&session.data.login)
        .await
        .map_err(unavailable)?;
    Ok(json(&StoreList { stores }))
}

// [spec:blobby:req:http.links]
// [spec:blobby:req:http.audit]
async fn read_link<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let store = state.store(&request)?;
    if !state.permissions(&session, store).await?.read {
        return Err(failure(
            ErrorCode::Forbidden,
            format!("you may not read {}", store.name),
        ));
    }
    let link = state
        .account
        .container_link(&store.container, Access::Read, state.link_expiry())
        .map_err(unavailable)?;
    state
        .audit(&session.data, Action::ReadLink, Some(store), None)
        .await?;
    Ok(json(&LinkResponse {
        url: link.url().clone(),
        expires_at: link.expires_at(),
    }))
}

// [spec:blobby:req:http.uploads]
// [spec:blobby:req:http.audit]
async fn upload_link<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    mut request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let store = state.store(&request)?;
    let asked: UploadRequest = body(&mut request).await?;
    if !state.permissions(&session, store).await?.upload {
        return Err(failure(
            ErrorCode::Forbidden,
            format!("you may not upload to {}", store.name),
        ));
    }
    if state.holds(store, &asked.path).await? {
        return Err(failure(
            ErrorCode::Conflict,
            format!("{} already holds a file at {}", store.name, asked.path),
        ));
    }
    let link = state
        .account
        .upload_link(&store.container, &asked.path, state.link_expiry())
        .map_err(unavailable)?;
    state
        .audit(
            &session.data,
            Action::UploadLink,
            Some(store),
            Some(&asked.path),
        )
        .await?;
    Ok(json(&LinkResponse {
        url: link.url().clone(),
        expires_at: link.expires_at(),
    }))
}

// [spec:blobby:req:http.delete]
// [spec:blobby:req:http.audit]
async fn delete_file<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let store = state.store(&request)?;
    if !state.permissions(&session, store).await?.delete {
        return Err(failure(
            ErrorCode::Forbidden,
            format!("only administrators may delete from {}", store.name),
        ));
    }
    let path = BlobPath::parse(request.raw_path_param("path").unwrap_or_default())
        .map_err(|error| failure(ErrorCode::BadRequest, error.to_string()))?;
    let nothing_there = || {
        failure(
            ErrorCode::NotFound,
            format!("{} holds nothing at {path}", store.name),
        )
    };
    if !state.holds(store, &path).await? {
        return Err(nothing_there());
    }
    state
        .audit(&session.data, Action::Delete, Some(store), Some(&path))
        .await?;
    let delete = state.own_link(store, Access::Delete)?;
    if !state
        .blobs
        .delete(delete.url(), &path)
        .await
        .map_err(unavailable)?
    {
        return Err(nothing_there());
    }
    Ok(Response::builder().status(StatusCode::NO_CONTENT).finish())
}

fn handler<V, M, F, Fut>(
    state: &Arc<AppState<V, M>>,
    f: F,
) -> impl Endpoint<Output = Response> + use<V, M, F, Fut>
where
    V: TokenVerifier + 'static,
    M: MembershipSource + 'static,
    F: Fn(Arc<AppState<V, M>>, Request) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = poem::Result<Response>> + Send + 'static,
{
    let state = state.clone();
    poem::endpoint::make(move |request| f(state.clone(), request))
}

/// Every API route. `server::app` puts them behind the session middleware.
// [spec:blobby:def:http]
// [spec:blobby:req:http.auth]
pub fn routes<V, M>(state: Arc<AppState<V, M>>) -> Route
where
    V: TokenVerifier + 'static,
    M: MembershipSource + 'static,
{
    Route::new()
        .at("/api/v1/info", get(handler(&state, info)))
        .at(
            "/api/v1/session",
            post(handler(&state, sign_in)).delete(handler(&state, sign_out)),
        )
        .at("/api/v1/stores", get(handler(&state, stores)))
        .at(
            "/api/v1/stores/:store/links",
            post(handler(&state, read_link)),
        )
        .at(
            "/api/v1/stores/:store/uploads",
            post(handler(&state, upload_link)),
        )
        .at(
            "/api/v1/stores/:store/files/*path",
            delete(handler(&state, delete_file)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    // [spec:blobby:def:http/test]
    #[test]
    fn error_codes_map_to_http_statuses() {
        for (code, status) in [
            (ErrorCode::BadRequest, 400),
            (ErrorCode::Unauthorized, 401),
            (ErrorCode::Forbidden, 403),
            (ErrorCode::NotFound, 404),
            (ErrorCode::Conflict, 409),
            (ErrorCode::Unavailable, 503),
        ] {
            assert_eq!(failure(code, "x").into_response().status().as_u16(), status);
        }
    }
}
