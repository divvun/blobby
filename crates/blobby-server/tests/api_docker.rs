mod support;

use blobby_azure::{Access, Blobs};
use blobby_core::{Blake3Hash, BlobPath, StoreName, api::Endpoints};
use blobby_server::startup::{self, StartupError};
use jiff::{SignedDuration, Timestamp};
use pgorm::Connection as _;
use poem::http::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    github_user,
    server::{LINK_LIFETIME, blobby, blobby_auditing_to, row, store},
};
use trapezia::{
    user::{NewUser, PgUsers, UserStore as _},
    username::ascii::AsciiUsername,
};
use url::Url;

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
    let api = blobby().await;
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
    let api = blobby().await;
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
    let api = blobby().await;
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
    let api = blobby().await;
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
    let api = blobby().await;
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
    let session = blobby().await.member_session(&user).await;
    let unreachable = pgorm::connect("postgresql://blobby@127.0.0.1:1/blobby".parse().unwrap());
    let api = blobby_auditing_to(unreachable).await;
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
