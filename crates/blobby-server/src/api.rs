use std::{future::Future, sync::Arc};

use blobby_azure::{Access, Account, Blobs, StoreLink};
use blobby_core::{
    BlobPath, StoreName,
    api::{
        ApiError, CreateStoreRequest, ErrorCode, LinkResponse, ServerInfo, SessionRequest,
        SessionResponse, StoreList, UploadRequest,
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
    login::{Login, LoginError, SessionData, Sessions, TokenVerifier},
    permissions::{MembershipSource, Permissions, TeamPermissions},
    stores::{Store, Stores},
};

const MAX_BODY_BYTES: usize = 64 * 1024;
pub(crate) const OWN_LINK_LIFETIME: SignedDuration = SignedDuration::from_mins(5);

pub(crate) type Session = trapezia::session::postgres::Session<SessionData>;

// [spec:blobby:def:http+1]
pub struct AppState<V, M> {
    pub login: Login<V, M>,
    pub permissions: Arc<TeamPermissions<M>>,
    pub sessions: Arc<Sessions>,
    pub account: Account,
    pub stores: Stores,
    pub link_lifetime: SignedDuration,
    pub audit: Audit,
    pub info: ServerInfo,
    pub blobs: Blobs,
    pub public_url: Url,
}

// [spec:blobby:def:http+1]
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
    // [spec:blobby:req:http.links+1]
    // [spec:blobby:req:http.uploads+1]
    // [spec:blobby:req:http.delete+1]
    async fn store(&self, request: &Request) -> poem::Result<Store> {
        let raw = request.raw_path_param("store").unwrap_or_default();
        let name = StoreName::parse(raw)
            .map_err(|error| failure(ErrorCode::BadRequest, error.to_string()))?;
        self.find_store(&name)
            .await?
            .ok_or_else(|| failure(ErrorCode::NotFound, format!("there is no store {name}")))
    }

    /// The store named `name`, if its container exists.
    // [spec:blobby:req:stores.listing]
    pub(crate) async fn find_store(&self, name: &StoreName) -> poem::Result<Option<Store>> {
        self.stores
            .find(&self.account, name)
            .await
            .map_err(unavailable)
    }

    /// Every store, in name order.
    // [spec:blobby:req:stores.listing]
    pub(crate) async fn all_stores(&self) -> poem::Result<Vec<Store>> {
        self.stores.list(&self.account).await.map_err(unavailable)
    }

    pub(crate) async fn permissions(&self, session: &Session) -> poem::Result<Permissions> {
        self.permissions
            .permissions(&session.data.login)
            .await
            .map_err(unavailable)
    }

    /// Creates the store `name` for `who`, an admin, audit row first.
    // [spec:blobby:req:http.stores.create]
    // [spec:blobby:req:http.audit+1]
    pub(crate) async fn create_store(
        &self,
        who: &SessionData,
        name: StoreName,
    ) -> poem::Result<Store> {
        let store = Store::new(name);
        let taken = || {
            failure(
                ErrorCode::Conflict,
                format!("there is already a store {}", store.name),
            )
        };
        if self.find_store(&store.name).await?.is_some() {
            return Err(taken());
        }
        self.audit(who, Action::CreateStore, Some(&store), None)
            .await?;
        let created = self
            .blobs
            .create_container(&self.account.container_creation_link(&store.container))
            .await
            .map_err(unavailable)?;
        self.stores.forget();
        if !created {
            return Err(taken());
        }
        Ok(store)
    }

    /// Removes `store`, which must hold nothing, for `who`, an admin, audit row first. A file
    /// uploaded through a link issued earlier, between the check and the deletion, goes with it.
    // [spec:blobby:req:http.stores.remove]
    // [spec:blobby:req:http.audit+1]
    pub(crate) async fn remove_store(&self, who: &SessionData, store: &Store) -> poem::Result<()> {
        let read = self.own_link(store, Access::Read)?;
        let top = self
            .blobs
            .list_level(read.url(), "", None)
            .await
            .map_err(unavailable)?;
        if !top.blobs.is_empty() || !top.prefixes.is_empty() {
            return Err(failure(
                ErrorCode::Conflict,
                format!(
                    "{} still holds files, which must be deleted first",
                    store.name
                ),
            ));
        }
        self.audit(who, Action::RemoveStore, Some(store), None)
            .await?;
        let removed = self
            .blobs
            .delete_container(&self.account.container_deletion_link(&store.container))
            .await
            .map_err(unavailable)?;
        self.stores.forget();
        if !removed {
            return Err(failure(
                ErrorCode::NotFound,
                format!("there is no store {}", store.name),
            ));
        }
        Ok(())
    }

    // [spec:blobby:req:http.audit+1]
    async fn audit(
        &self,
        who: &SessionData,
        action: Action,
        store: Option<&Store>,
        path: Option<&BlobPath>,
    ) -> poem::Result<()> {
        self.audit
            .record(who, action, store.map(|store| &store.name), path)
            .await
            .map_err(unavailable)
    }

    /// Writes the audit row for the login that issued `response`, answering its session's id.
    // [spec:blobby:req:http.audit+1]
    // [spec:blobby:req:web.login.finish+1]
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
    fn own_link(&self, store: &Store, access: Access) -> poem::Result<StoreLink> {
        self.account
            .container_link(
                &store.container,
                access,
                Timestamp::now() + OWN_LINK_LIFETIME,
            )
            .map_err(unavailable)
    }

    async fn holds(&self, store: &Store, path: &BlobPath) -> poem::Result<bool> {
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

// [spec:blobby:req:http.session+1]
// [spec:blobby:req:http.audit+1]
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
        Err(LoginError::NoAccess) => {
            return Err(failure(
                ErrorCode::Forbidden,
                LoginError::NoAccess.to_string(),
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

// [spec:blobby:req:http.session+1]
async fn sign_out<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    state.login.logout(session.id).await.map_err(unavailable)?;
    Ok(Response::builder().status(StatusCode::NO_CONTENT).finish())
}

// [spec:blobby:req:http.stores+1]
async fn stores<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let permissions = state.permissions(&session).await?;
    let stores = if permissions.read {
        state
            .all_stores()
            .await?
            .into_iter()
            .map(|store| permissions.in_store(store.name))
            .collect()
    } else {
        Vec::new()
    };
    Ok(json(&StoreList {
        stores,
        admin: permissions.admin,
    }))
}

// [spec:blobby:req:http.stores.create]
async fn create_store<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    mut request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let asked: CreateStoreRequest = body(&mut request).await?;
    let permissions = state.permissions(&session).await?;
    if !permissions.admin {
        return Err(failure(
            ErrorCode::Forbidden,
            "only administrators may create stores",
        ));
    }
    let store = state.create_store(&session.data, asked.store).await?;
    let mut response = json(&permissions.in_store(store.name));
    response.set_status(StatusCode::CREATED);
    Ok(response)
}

// [spec:blobby:req:http.stores.remove]
async fn remove_store<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    if !state.permissions(&session).await?.admin {
        return Err(failure(
            ErrorCode::Forbidden,
            "only administrators may remove stores",
        ));
    }
    let store = state.store(&request).await?;
    state.remove_store(&session.data, &store).await?;
    Ok(Response::builder().status(StatusCode::NO_CONTENT).finish())
}

// [spec:blobby:req:http.links+1]
// [spec:blobby:req:http.audit+1]
async fn read_link<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let store = state.store(&request).await?;
    if !state.permissions(&session).await?.read {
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
        .audit(&session.data, Action::ReadLink, Some(&store), None)
        .await?;
    Ok(json(&LinkResponse {
        url: link.url().clone(),
        expires_at: link.expires_at(),
    }))
}

// [spec:blobby:req:http.uploads+1]
// [spec:blobby:req:http.audit+1]
async fn upload_link<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    mut request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let store = state.store(&request).await?;
    let asked: UploadRequest = body(&mut request).await?;
    if !state.permissions(&session).await?.upload {
        return Err(failure(
            ErrorCode::Forbidden,
            format!("you may not upload to {}", store.name),
        ));
    }
    if state.holds(&store, &asked.path).await? {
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
            Some(&store),
            Some(&asked.path),
        )
        .await?;
    Ok(json(&LinkResponse {
        url: link.url().clone(),
        expires_at: link.expires_at(),
    }))
}

// [spec:blobby:req:http.delete+1]
// [spec:blobby:req:http.audit+1]
async fn delete_file<V: TokenVerifier, M: MembershipSource>(
    state: Arc<AppState<V, M>>,
    request: Request,
) -> poem::Result<Response> {
    let session = caller(&request)?;
    let store = state.store(&request).await?;
    if !state.permissions(&session).await?.delete {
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
    if !state.holds(&store, &path).await? {
        return Err(nothing_there());
    }
    state
        .audit(&session.data, Action::Delete, Some(&store), Some(&path))
        .await?;
    let delete = state.own_link(&store, Access::Delete)?;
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
// [spec:blobby:def:http+1]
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
        .at(
            "/api/v1/stores",
            get(handler(&state, stores)).post(handler(&state, create_store)),
        )
        .at(
            "/api/v1/stores/:store",
            delete(handler(&state, remove_store)),
        )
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

    // [spec:blobby:def:http+1/test]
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
