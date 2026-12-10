mod support;

use std::sync::Arc;

use blobby_azure::{Access, Account, Blobs, ContainerName};
use blobby_core::{
    Blake3Hash, BlobPath, StoreName,
    api::{Endpoints, ServerInfo},
};
use blobby_server::{
    api::{self, AppState},
    audit::Audit,
    config::StoreConfig,
    login::{Login, Sessions},
    permissions::TeamPermissions,
    startup::{self, StartupError},
};
use jiff::{SignedDuration, Timestamp};
use pgorm::Connection as _;
use poem::{
    Endpoint, Response,
    http::{Method, StatusCode},
    test::TestClient,
};
use serde_json::{Value, json};
use support::{FakeTeams, FakeVerifier, github_user};
use trapezia::{
    github::GitHubUser,
    user::{NewUser, PgUsers, UserStore as _},
    username::ascii::AsciiUsername,
};
use url::Url;

const LINK_LIFETIME: SignedDuration = SignedDuration::from_mins(30);

struct Api<E> {
    client: TestClient<E>,
    verifier: FakeVerifier,
    teams: FakeTeams,
    pool: pgorm::DatabasePool,
    account: Account,
    sme: ContainerName,
}

fn store(name: &str, container: &ContainerName) -> StoreConfig {
    StoreConfig {
        name: StoreName::parse(name).unwrap(),
        container: container.clone(),
        team: format!("speech-{name}"),
    }
}

/// The API over fresh `sme` and `smj` containers, writing its audit rows through `audit`.
async fn api_auditing_to(audit: pgorm::DatabasePool) -> Api<impl Endpoint<Output = Response>> {
    let pool = support::pool();
    let account = support::azurite(support::AZURITE_KEY);
    let sme = support::container("api-sme");
    let stores = vec![
        store("sme", &sme),
        store("smj", &support::container("api-smj")),
    ];
    startup::ensure_containers(&account, &stores).await.unwrap();
    let verifier = FakeVerifier::default();
    let teams = FakeTeams::default();
    let permissions = Arc::new(TeamPermissions::new(
        teams.clone(),
        "giellalt".to_owned(),
        "speech-admins".to_owned(),
        stores.clone(),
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
        stores,
        link_lifetime: LINK_LIFETIME,
        audit: Audit::new(audit),
        info: ServerInfo {
            github_client_id: "Iv1.blobby-test".to_owned(),
            github_url: Url::parse("https://github.com/").unwrap(),
        },
        blobs: Blobs::default(),
    });
    Api {
        client: TestClient::new(api::routes(state)),
        verifier,
        teams,
        pool,
        account: support::azurite(support::AZURITE_KEY),
        sme,
    }
}

async fn api() -> Api<impl Endpoint<Output = Response>> {
    api_auditing_to(support::pool()).await
}

impl<E: Endpoint<Output = Response>> Api<E> {
    async fn call(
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

    async fn sign_in(&self, token: &str) -> (StatusCode, Value) {
        self.call(
            Method::POST,
            "/api/v1/session",
            None,
            Some(json!({ "github_token": token })),
        )
        .await
    }

    /// Signs `user` in as a member of the `sme` team, answering their session token.
    async fn member_session(&self, user: &GitHubUser) -> String {
        self.session_in("speech-sme", user).await
    }

    async fn session_in(&self, team: &str, user: &GitHubUser) -> String {
        self.teams.join(team, &user.login);
        let token = format!("token-{}", user.login);
        self.verifier.issue(&token, user);
        let (status, body) = self.sign_in(&token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["token"].as_str().unwrap().to_owned()
    }

    /// Stores `contents` at `path` in `sme`, bypassing the API.
    async fn put(&self, path: &BlobPath, contents: &[u8]) {
        let link = self
            .account
            .upload_link(&self.sme, path, Timestamp::now() + LINK_LIFETIME)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("blob");
        std::fs::write(&file, contents).unwrap();
        Blobs::default()
            .upload_file(
                link.url(),
                path,
                &file,
                Blake3Hash::of_reader(contents).unwrap(),
            )
            .await
            .unwrap();
    }

    async fn holds(&self, path: &BlobPath) -> bool {
        let read = self
            .account
            .container_link(&self.sme, Access::Read, Timestamp::now() + LINK_LIFETIME)
            .unwrap();
        Blobs::default()
            .properties(read.url(), path)
            .await
            .unwrap()
            .is_some()
    }

    async fn delete(&self, session: &str, store: &str, path: &str) -> (StatusCode, Value) {
        let path = format!("/api/v1/stores/{store}/files/{path}");
        self.call(Method::DELETE, &path, Some(session), None).await
    }

    async fn audited(&self, login: &str) -> Vec<(String, Option<String>, Option<String>)> {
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

fn row(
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

fn link(body: &Value) -> (Url, Timestamp) {
    (
        Url::parse(body["url"].as_str().unwrap()).unwrap(),
        body["expires_at"].as_str().unwrap().parse().unwrap(),
    )
}

fn lasts_the_link_lifetime(expires_at: Timestamp) {
    let left = expires_at - Timestamp::now();
    assert!(
        left > LINK_LIFETIME - SignedDuration::from_mins(1) && left <= LINK_LIFETIME,
        "{left:?} left"
    );
}

// [spec:blobby:def:http/test]
// [spec:blobby:req:http.session/test]
// [spec:blobby:req:http.stores/test]
// [spec:blobby:req:http.audit/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn sessions_are_exchanged_audited_and_ended() {
    let api = api().await;
    let (status, info) = api.call(Method::GET, "/api/v1/info", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["github_client_id"], "Iv1.blobby-test");

    for (token, status, code) in [
        ("never-issued", StatusCode::UNAUTHORIZED, "unauthorized"),
        (
            "github-is-down",
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        ),
    ] {
        let (answered, body) = api.sign_in(token).await;
        assert_eq!((answered, body["code"].as_str()), (status, Some(code)));
    }
    let outsider = github_user();
    api.verifier.issue("outsider", &outsider);
    let (status, body) = api.sign_in("outsider").await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden"))
    );

    let squatted = github_user();
    PgUsers::<AsciiUsername>::new(api.pool.clone(), "users")
        .create_user(NewUser::new(&squatted.login).unwrap())
        .await
        .unwrap();
    api.teams.join("speech-sme", &squatted.login);
    api.verifier.issue("squatted", &squatted);
    let (status, body) = api.sign_in("squatted").await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );

    let user = github_user();
    let session = api.member_session(&user).await;
    assert_eq!(api.audited(&user.login).await, [row("login", None, None)]);
    assert!(api.audited(&outsider.login).await.is_empty());

    let (status, stores) = api
        .call(Method::GET, "/api/v1/stores", Some(&session), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        stores,
        json!({ "stores": [{ "store": "sme", "read": true, "upload": true, "delete": false }] })
    );

    let (status, _) = api
        .call(Method::DELETE, "/api/v1/session", Some(&session), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = api
        .call(Method::GET, "/api/v1/stores", Some(&session), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// [spec:blobby:req:http.auth/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn routes_need_a_session_except_info_and_login() {
    let api = api().await;
    let unknown = format!("trapezia_session.v1.{}", uuid::Uuid::new_v4());
    for session in [None, Some("not-a-session-token"), Some(unknown.as_str())] {
        for (method, path, body) in [
            (Method::GET, "/api/v1/stores", None),
            (Method::DELETE, "/api/v1/session", None),
            (Method::POST, "/api/v1/stores/sme/links", None),
            (
                Method::DELETE,
                "/api/v1/stores/sme/files/takes/one.wav",
                None,
            ),
            (
                Method::POST,
                "/api/v1/stores/sme/uploads",
                Some(json!({ "path": "takes/one.wav" })),
            ),
        ] {
            let (status, answer) = api.call(method.clone(), path, session, body).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
            assert_eq!(answer["code"], "unauthorized");
        }
    }
}

// [spec:blobby:req:http.links/test]
// [spec:blobby:req:http.audit/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn read_links_follow_permissions_and_are_audited() {
    let api = api().await;
    let user = github_user();
    let session = api.member_session(&user).await;

    for (store, status) in [
        ("sma", StatusCode::NOT_FOUND),
        ("S%20M", StatusCode::BAD_REQUEST),
        ("smj", StatusCode::FORBIDDEN),
    ] {
        let path = format!("/api/v1/stores/{store}/links");
        let (answered, body) = api.call(Method::POST, &path, Some(&session), None).await;
        assert_eq!(answered, status, "{store}");
        assert!(body.get("url").is_none());
    }

    let (status, body) = api
        .call(
            Method::POST,
            "/api/v1/stores/sme/links",
            Some(&session),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (url, expires_at) = link(&body);
    assert!(url.path().ends_with(api.sme.as_str()));
    assert!(
        url.query_pairs()
            .any(|(key, value)| key == "sp" && value == Access::Read.permissions())
    );
    lasts_the_link_lifetime(expires_at);
    assert!(Blobs::default().list(&url, None).await.unwrap().is_empty());

    assert_eq!(
        api.audited(&user.login).await,
        [
            row("login", None, None),
            row("read_link", Some("sme"), None)
        ]
    );
}

// [spec:blobby:req:http.uploads/test]
// [spec:blobby:req:http.audit/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn upload_links_are_refused_for_taken_paths() {
    let api = api().await;
    let user = github_user();
    let session = api.member_session(&user).await;
    let asked = json!({ "path": "takes/one.wav" });

    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/stores/smj/uploads",
            Some(&session),
            Some(asked.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/stores/sme/uploads",
            Some(&session),
            Some(json!({ "path": "../one.wav" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = api
        .call(
            Method::POST,
            "/api/v1/stores/sme/uploads",
            Some(&session),
            Some(asked.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (url, expires_at) = link(&body);
    assert!(url.path().ends_with(&format!("{}/takes/one.wav", api.sme)));
    lasts_the_link_lifetime(expires_at);

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("one.wav");
    std::fs::write(&file, b"RIFF one take").unwrap();
    let path = BlobPath::parse("takes/one.wav").unwrap();
    Blobs::default()
        .upload_file(
            &url,
            &path,
            &file,
            Blake3Hash::of_reader(&b"RIFF one take"[..]).unwrap(),
        )
        .await
        .unwrap();

    let (status, body) = api
        .call(
            Method::POST,
            "/api/v1/stores/sme/uploads",
            Some(&session),
            Some(asked),
        )
        .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );

    assert_eq!(
        api.audited(&user.login).await,
        [
            row("login", None, None),
            row("upload_link", Some("sme"), Some("takes/one.wav")),
        ]
    );
}

// [spec:blobby:req:http.delete/test]
// [spec:blobby:req:http.audit/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn only_administrators_delete_and_deletions_are_audited() {
    let api = api().await;
    let path = BlobPath::parse("čállin/take #1?.wav").unwrap();
    api.put(&path, b"RIFF a take").await;
    let encoded = Endpoints::new(Url::parse("http://blobby.test/").unwrap())
        .file(&StoreName::parse("sme").unwrap(), &path);
    let encoded = encoded
        .path()
        .trim_start_matches("/api/v1/stores/sme/files/");

    let member = github_user();
    let session = api.member_session(&member).await;
    let (status, body) = api.delete(&session, "sme", encoded).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden"))
    );
    assert!(api.holds(&path).await);

    let admin = github_user();
    let session = api.session_in("speech-admins", &admin).await;
    for (store, file, status) in [
        ("sma", encoded, StatusCode::NOT_FOUND),
        ("sme", "takes/missing.wav", StatusCode::NOT_FOUND),
        ("sme", "%2E%2E/escape.wav", StatusCode::BAD_REQUEST),
    ] {
        let (answered, _) = api.delete(&session, store, file).await;
        assert_eq!(answered, status, "{store} {file}");
    }
    let (status, _) = api.delete(&session, "sme", encoded).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!api.holds(&path).await);

    assert_eq!(
        api.audited(&admin.login).await,
        [
            row("login", None, None),
            row("delete", Some("sme"), Some(path.as_str())),
        ]
    );
}

// [spec:blobby:req:http.audit/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn unwritable_audit_withholds_links_sessions_and_deletes() {
    let user = github_user();
    let session = api().await.member_session(&user).await;
    let unreachable = pgorm::connect("postgresql://blobby@127.0.0.1:1/blobby".parse().unwrap());
    let api = api_auditing_to(unreachable).await;
    api.teams.join("speech-admins", &user.login);
    api.verifier.issue("member", &user);

    let (status, body) = api.sign_in("member").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.get("token").is_none());
    for (path, asked) in [
        ("/api/v1/stores/sme/links", None),
        (
            "/api/v1/stores/sme/uploads",
            Some(json!({ "path": "takes/one.wav" })),
        ),
    ] {
        let (status, body) = api.call(Method::POST, path, Some(&session), asked).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(body["code"], "unavailable");
        assert!(body.get("url").is_none());
    }

    let kept = BlobPath::parse("takes/kept.wav").unwrap();
    api.put(&kept, b"RIFF kept").await;
    let (status, _) = api.delete(&session, "sme", "takes/kept.wav").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(api.holds(&kept).await, "deleted without an audit row");
}

// [spec:blobby:req:startup.containers/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn containers_are_created_once_and_then_found() {
    let account = support::azurite(support::AZURITE_KEY);
    let stores = [store("sme", &support::container("startup"))];
    startup::ensure_containers(&account, &stores).await.unwrap();
    startup::ensure_containers(&account, &stores).await.unwrap();
    let read = account
        .container_link(
            &stores[0].container,
            Access::Read,
            Timestamp::now() + LINK_LIFETIME,
        )
        .unwrap();
    assert!(
        Blobs::default()
            .list(read.url(), None)
            .await
            .unwrap()
            .is_empty()
    );

    let wrong_key = support::azurite(
        "bm90IHRoZSBhenVyaXRlIGtleSwgc28gZXZlcnkgc2lnbmF0dXJlIGlzIHdyb25nISEhISEhISEhISEhISEhIQ==",
    );
    let refused = [store("sme", &support::container("startup"))];
    assert!(matches!(
        startup::ensure_containers(&wrong_key, &refused).await,
        Err(StartupError::Container { status: 403, .. })
    ));
}

// [spec:blobby:req:startup.database/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn database_connections_never_fall_back_to_plaintext() {
    assert!(matches!(
        startup::connect_database("postgresql://blobby@localhost/blobby?sslmode=sometimes"),
        Err(StartupError::DatabaseUrl)
    ));
    let url = support::database_url();
    let separator = if url.contains('?') { '&' } else { '?' };

    let plain = startup::connect_database(&format!("{url}{separator}sslmode=disable")).unwrap();
    let conn = plain.get().await.unwrap();
    let one: i32 = conn.query_one("SELECT 1", &[]).await.unwrap().get(0);
    assert_eq!(one, 1);

    for mode in ["", "sslmode=prefer", "sslmode=require"] {
        let url = if mode.is_empty() {
            url.clone()
        } else {
            format!("{url}{separator}{mode}")
        };
        let pool = startup::connect_database(&url).unwrap();
        assert!(pool.get().await.is_err(), "{mode} connected without TLS");
    }
}
