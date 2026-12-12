use blobby_core::{
    BlobPath, StoreName,
    api::{
        ApiError, CreateStoreRequest, Endpoints, ErrorCode, LinkResponse, ServerInfo,
        SessionRequest, SessionResponse, StoreAccess, UploadRequest,
    },
};
use reqwest::{RequestBuilder, StatusCode};
use secrecy::{ExposeSecret as _, SecretString};
use serde::de::DeserializeOwned;
use url::Url;

// [spec:blobby:def:cli]
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("{0}")]
    Api(ApiError),
    #[error("could not reach the blobby server: {0}")]
    Http(#[source] reqwest::Error),
    #[error("the blobby server answered {0} without saying why")]
    Unexpected(StatusCode),
}

impl ClientError {
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Api(error) => Some(error.code),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for ClientError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.without_url())
    }
}

/// Calls to a blobby server, made as the session it holds, if any.
// [spec:blobby:def:cli]
pub struct Client {
    http: reqwest::Client,
    endpoints: Endpoints,
    session: Option<SecretString>,
}

impl Client {
    pub fn new(http: reqwest::Client, server: Url) -> Self {
        Self {
            http,
            endpoints: Endpoints::new(server),
            session: None,
        }
    }

    pub fn with_session(mut self, token: SecretString) -> Self {
        self.session = Some(token);
        self
    }

    async fn send(&self, request: RequestBuilder) -> Result<reqwest::Response, ClientError> {
        let request = match &self.session {
            Some(token) => request.bearer_auth(token.expose_secret()),
            None => request,
        };
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        match response.json::<ApiError>().await {
            Ok(error) => Err(ClientError::Api(error)),
            Err(_) => Err(ClientError::Unexpected(status)),
        }
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ClientError> {
        Ok(self.send(request).await?.json().await?)
    }

    // [spec:blobby:req:cli.login.device]
    pub async fn info(&self) -> Result<ServerInfo, ClientError> {
        self.json(self.http.get(self.endpoints.info())).await
    }

    // [spec:blobby:req:cli.login.exchange]
    pub async fn sign_in(
        &self,
        github_token: &SecretString,
    ) -> Result<SessionResponse, ClientError> {
        let request = SessionRequest {
            github_token: github_token.expose_secret().to_owned(),
        };
        self.json(self.http.post(self.endpoints.session()).json(&request))
            .await
    }

    // [spec:blobby:req:cli.logout]
    pub async fn sign_out(&self) -> Result<(), ClientError> {
        self.send(self.http.delete(self.endpoints.session()))
            .await
            .map(drop)
    }

    // [spec:blobby:req:cli.token]
    pub async fn read_link(&self, store: &StoreName) -> Result<LinkResponse, ClientError> {
        self.json(self.http.post(self.endpoints.links(store))).await
    }

    // [spec:blobby:req:cli.rm]
    pub async fn delete(&self, store: &StoreName, path: &BlobPath) -> Result<(), ClientError> {
        self.send(self.http.delete(self.endpoints.file(store, path)))
            .await
            .map(drop)
    }

    // [spec:blobby:req:cli.store.create]
    pub async fn create_store(&self, store: &StoreName) -> Result<StoreAccess, ClientError> {
        let request = CreateStoreRequest {
            store: store.clone(),
        };
        self.json(self.http.post(self.endpoints.stores()).json(&request))
            .await
    }

    // [spec:blobby:req:cli.store.remove]
    pub async fn remove_store(&self, store: &StoreName) -> Result<(), ClientError> {
        self.send(self.http.delete(self.endpoints.store(store)))
            .await
            .map(drop)
    }

    // [spec:blobby:req:cli.upload.send+1]
    pub async fn upload_link(
        &self,
        store: &StoreName,
        path: &BlobPath,
    ) -> Result<LinkResponse, ClientError> {
        let request = UploadRequest { path: path.clone() };
        self.json(self.http.post(self.endpoints.uploads(store)).json(&request))
            .await
    }
}
