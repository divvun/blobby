use std::sync::Arc;

use blobby_azure::{Access, Account, Blobs, ContainerName};
use blobby_core::{Blake3Hash, BlobPath, StoreName, api::ServerInfo};
use blobby_server::{
    api::AppState,
    audit::Audit,
    login::{Login, Sessions},
    permissions::TeamPermissions,
    server,
    stores::Stores,
};
use jiff::{SignedDuration, Timestamp};
use pgorm::Connection as _;
use poem::{
    EndpointExt as _, Response, Server,
    endpoint::BoxEndpoint,
    http::{Method, StatusCode},
    listener::{Acceptor as _, Listener as _, TcpListener},
    test::TestClient,
};
use serde_json::{Value, json};
use trapezia::github::GitHubUser;
use url::Url;

use crate::{FakeTeams, FakeVerifier};

pub const PUBLIC_URL: &str = "https://blobby.test/";

pub const LINK_LIFETIME: SignedDuration = SignedDuration::from_mins(30);

/// Listing pages this small make paging show with a handful of files.
pub const PAGE_SIZE: u32 = 3;

/// The access team: members read and upload in every store.
pub const ACCESS_TEAM: &str = "blob-access";

/// The admin team: members also delete, and create and remove stores.
pub const ADMIN_TEAM: &str = "blob-admins";

/// The whole server over two fresh stores, `sme-…` and `smj-…`, with fakes for GitHub.
pub struct Blobby {
    pub client: TestClient<BoxEndpoint<'static, Response>>,
    state: Arc<AppState<FakeVerifier, FakeTeams>>,
    pub verifier: FakeVerifier,
    pub teams: FakeTeams,
    pub pool: pgorm::DatabasePool,
    pub account: Account,
    pub sme: StoreName,
    pub smj: StoreName,
}

pub async fn create_store(account: &Account, name: &StoreName) {
    let container = ContainerName::parse(name.as_str()).unwrap();
    let creation = account.container_creation_link(&container);
    assert!(Blobs::default().create_container(&creation).await.unwrap());
}

/// A server writing its audit rows through `audit`.
pub async fn blobby_auditing_to(audit: pgorm::DatabasePool) -> Blobby {
    let pool = crate::pool();
    let account = crate::azurite(crate::AZURITE_KEY);
    let sme = crate::store_name("sme");
    let smj = crate::store_name("smj");
    for store in [&sme, &smj] {
        create_store(&account, store).await;
    }
    let verifier = FakeVerifier::default();
    let teams = FakeTeams::default();
    let permissions = Arc::new(TeamPermissions::new(
        teams.clone(),
        "giellalt".to_owned(),
        ACCESS_TEAM.to_owned(),
        ADMIN_TEAM.to_owned(),
    ));
    let sessions = Arc::new(Sessions::new(pool.clone(), "sessions"));
    let state = Arc::new(AppState {
        login: Login::new(
            verifier.clone(),
            permissions.clone(),
            pool.clone(),
            sessions.clone(),
        ),
        permissions,
        sessions,
        account,
        stores: Stores::default(),
        link_lifetime: LINK_LIFETIME,
        audit: Audit::new(audit),
        info: ServerInfo {
            github_client_id: "Iv1.blobby-test".to_owned(),
            github_url: Url::parse("https://github.com/").unwrap(),
        },
        blobs: Blobs::default().with_page_size(PAGE_SIZE),
        public_url: Url::parse(PUBLIC_URL).unwrap(),
    });
    Blobby {
        client: TestClient::new(server::app(state.clone()).boxed()),
        state,
        verifier,
        teams,
        pool,
        account: crate::azurite(crate::AZURITE_KEY),
        sme,
        smj,
    }
}

pub async fn blobby() -> Blobby {
    blobby_auditing_to(crate::pool()).await
}

impl Blobby {
    /// Serves the same server on a loopback port, for clients that need a real address.
    pub async fn listen(&self) -> Url {
        let acceptor = TcpListener::bind("127.0.0.1:0")
            .into_acceptor()
            .await
            .unwrap();
        let address = *acceptor.local_addr()[0].as_socket_addr().unwrap();
        tokio::spawn(Server::new_with_acceptor(acceptor).run(server::app(self.state.clone())));
        Url::parse(&format!("http://{address}/")).unwrap()
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        session: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = self.client.request(method, path);
        if let Some(token) = session {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        if let Some(body) = body {
            request = request.body_json(&body);
        }
        let response = request.send().await.0;
        let status = response.status();
        let bytes = response.into_body().into_vec().await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    pub async fn sign_in(&self, token: &str) -> (StatusCode, Value) {
        self.call(
            Method::POST,
            "/api/v1/session",
            None,
            Some(json!({ "github_token": token })),
        )
        .await
    }

    /// Signs `user` in as a member of the access team, answering their session token.
    pub async fn member_session(&self, user: &GitHubUser) -> String {
        self.session_in(ACCESS_TEAM, user).await
    }

    /// Signs `user` in as an administrator, answering their session token.
    pub async fn admin_session(&self, user: &GitHubUser) -> String {
        self.session_in(ADMIN_TEAM, user).await
    }

    fn sme_container(&self) -> ContainerName {
        ContainerName::parse(self.sme.as_str()).unwrap()
    }

    pub async fn session_in(&self, team: &str, user: &GitHubUser) -> String {
        self.teams.join(team, &user.login);
        let token = format!("token-{}", user.login);
        self.verifier.issue(&token, user);
        let (status, body) = self.sign_in(&token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["token"].as_str().unwrap().to_owned()
    }

    /// Stores `contents` at `path` in the `sme-…` store, bypassing the API.
    pub async fn put(&self, path: &BlobPath, contents: &[u8]) {
        let hash = Blake3Hash::of_reader(contents).unwrap();
        self.put_recording(path, contents, Some(hash)).await;
    }

    /// Stores `contents` at `path` in the `sme-…` store with `recorded` as its `blake3` metadata, right or
    /// wrong, or with none.
    pub async fn put_recording(
        &self,
        path: &BlobPath,
        contents: &[u8],
        recorded: Option<Blake3Hash>,
    ) {
        let link = self
            .account
            .upload_link(
                &self.sme_container(),
                path,
                Timestamp::now() + LINK_LIFETIME,
            )
            .unwrap();
        let mut request = reqwest::Client::new()
            .put(link.url().clone())
            .header("x-ms-version", "2021-08-06")
            .header("x-ms-blob-type", "BlockBlob")
            .header("If-None-Match", "*");
        if let Some(recorded) = recorded {
            request = request.header("x-ms-meta-blake3", recorded.to_string());
        }
        let response = request.body(contents.to_vec()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    pub async fn holds(&self, path: &BlobPath) -> bool {
        let read = self
            .account
            .container_link(
                &self.sme_container(),
                Access::Read,
                Timestamp::now() + LINK_LIFETIME,
            )
            .unwrap();
        Blobs::default()
            .properties(read.url(), path)
            .await
            .unwrap()
            .is_some()
    }

    pub async fn delete(&self, session: &str, store: &str, path: &str) -> (StatusCode, Value) {
        let path = format!("/api/v1/stores/{store}/files/{path}");
        self.call(Method::DELETE, &path, Some(session), None).await
    }

    pub async fn audited(&self, login: &str) -> Vec<(String, Option<String>, Option<String>)> {
        let conn = self.pool.get().await.unwrap();
        conn.query_all(
            "SELECT action, store, path FROM audit_events WHERE github_login = $1 ORDER BY id",
            &[&login],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect()
    }
}

pub fn row(
    action: &str,
    store: Option<&str>,
    path: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    (
        action.to_owned(),
        store.map(str::to_owned),
        path.map(str::to_owned),
    )
}
