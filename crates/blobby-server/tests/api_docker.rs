use blobby_test_support as support;

use blobby_azure::{Access, Blobs, ContainerName};
use blobby_core::{Blake3Hash, BlobPath, StoreName, api::Endpoints};
use blobby_server::{
    startup::{self, StartupError},
    stores::Stores,
};
use jiff::{SignedDuration, Timestamp};
use pgorm::Connection as _;
use poem::http::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    github_user,
    server::{ADMIN_TEAM, Blobby, LINK_LIFETIME, blobby, blobby_auditing_to, create_store, row},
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

/// The `StoreAccess` the listing gives for `store`, if it lists it.
fn listed(stores: &Value, store: &StoreName) -> Option<Value> {
    stores["stores"]
        .as_array()
        .unwrap()
        .iter()
        .find(|access| access["store"] == store.as_str())
        .cloned()
}

/// A session `user` opened on another server, sharing this one's database, where they were a
/// member of the access team. Here they are in no team.
async fn session_without_access(user: &trapezia::github::GitHubUser) -> String {
    blobby().await.member_session(user).await
}

// [spec:blobby:def:http+1/test]
// [spec:blobby:req:http.session+1/test]
// [spec:blobby:req:http.stores+1/test]
// [spec:blobby:req:http.audit+1/test]
// [spec:blobby:req:login.exchange+1/test]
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
    api.teams
        .join(support::server::ACCESS_TEAM, &squatted.login);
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
    assert_eq!(stores["admin"], false);
    for store in [&api.sme, &api.smj] {
        assert_eq!(
            listed(&stores, store),
            Some(json!({ "store": store.as_str(), "read": true, "upload": true, "delete": false }))
        );
    }

    let admin = github_user();
    let session_of_admin = api.admin_session(&admin).await;
    let (_, stores) = api
        .call(Method::GET, "/api/v1/stores", Some(&session_of_admin), None)
        .await;
    assert_eq!(stores["admin"], true);
    assert_eq!(listed(&stores, &api.sme).unwrap()["delete"], true);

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
    let sme = api.sme.as_str();
    let unknown = format!("trapezia_session.v1.{}", uuid::Uuid::new_v4());
    for session in [None, Some("not-a-session-token"), Some(unknown.as_str())] {
        for (method, path, body) in [
            (Method::GET, "/api/v1/stores".to_owned(), None),
            (
                Method::POST,
                "/api/v1/stores".to_owned(),
                Some(json!({ "store": "sma" })),
            ),
            (Method::DELETE, format!("/api/v1/stores/{sme}"), None),
            (Method::DELETE, "/api/v1/session".to_owned(), None),
            (Method::POST, format!("/api/v1/stores/{sme}/links"), None),
            (
                Method::DELETE,
                format!("/api/v1/stores/{sme}/files/takes/one.wav"),
                None,
            ),
            (
                Method::POST,
                format!("/api/v1/stores/{sme}/uploads"),
                Some(json!({ "path": "takes/one.wav" })),
            ),
        ] {
            let (status, answer) = api.call(method.clone(), &path, session, body).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
            assert_eq!(answer["code"], "unauthorized");
        }
    }
}

// [spec:blobby:req:http.links+1/test]
// [spec:blobby:req:http.audit+1/test]
// [spec:blobby:req:access.rules+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn read_links_follow_permissions_and_are_audited() {
    let api = blobby().await;
    let user = github_user();
    let session = api.member_session(&user).await;
    let missing = support::store_name("sma");

    for (store, status) in [
        (missing.as_str(), StatusCode::NOT_FOUND),
        ("S%20M", StatusCode::BAD_REQUEST),
    ] {
        let path = format!("/api/v1/stores/{store}/links");
        let (answered, body) = api.call(Method::POST, &path, Some(&session), None).await;
        assert_eq!(answered, status, "{store}");
        assert!(body.get("url").is_none());
    }
    let outsider = github_user();
    let elsewhere = session_without_access(&outsider).await;
    let path = format!("/api/v1/stores/{}/links", api.sme);
    let (status, body) = api.call(Method::POST, &path, Some(&elsewhere), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.get("url").is_none());

    let (status, body) = api.call(Method::POST, &path, Some(&session), None).await;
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
            row("read_link", Some(api.sme.as_str()), None)
        ]
    );
}

// [spec:blobby:req:http.uploads+1/test]
// [spec:blobby:req:http.audit+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn upload_links_are_refused_for_taken_paths() {
    let api = blobby().await;
    let user = github_user();
    let session = api.member_session(&user).await;
    let asked = json!({ "path": "takes/one.wav" });
    let uploads = format!("/api/v1/stores/{}/uploads", api.sme);

    let outsider = github_user();
    let elsewhere = session_without_access(&outsider).await;
    let (status, _) = api
        .call(
            Method::POST,
            &uploads,
            Some(&elsewhere),
            Some(asked.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = api
        .call(
            Method::POST,
            &uploads,
            Some(&session),
            Some(json!({ "path": "../one.wav" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = api
        .call(Method::POST, &uploads, Some(&session), Some(asked.clone()))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (url, expires_at) = link(&body);
    assert!(url.path().ends_with(&format!("{}/takes/one.wav", api.sme)));
    lasts_the_link_lifetime(expires_at);

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("one.wav");
    std::fs::write(&file, b"RIFF one take").unwrap();
    let path = BlobPath::parse("takes/one.wav").unwrap();
    let sent = Blobs::default()
        .upload_file(&url, &path, &file)
        .await
        .unwrap();
    assert_eq!(sent, Blake3Hash::of_reader(&b"RIFF one take"[..]).unwrap());

    let (status, body) = api
        .call(Method::POST, &uploads, Some(&session), Some(asked))
        .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );

    assert_eq!(
        api.audited(&user.login).await,
        [
            row("login", None, None),
            row("upload_link", Some(api.sme.as_str()), Some("takes/one.wav")),
        ]
    );
}

// [spec:blobby:req:http.delete+1/test]
// [spec:blobby:req:http.audit+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn only_administrators_delete_and_deletions_are_audited() {
    let api = blobby().await;
    let sme = api.sme.as_str();
    let path = BlobPath::parse("čállin/take #1?.wav").unwrap();
    api.put(&path, b"RIFF a take").await;
    let encoded = Endpoints::new(Url::parse("http://blobby.test/").unwrap()).file(&api.sme, &path);
    let encoded = encoded
        .path()
        .trim_start_matches(&format!("/api/v1/stores/{sme}/files/"))
        .to_owned();

    let member = github_user();
    let session = api.member_session(&member).await;
    let (status, body) = api.delete(&session, sme, &encoded).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden"))
    );
    assert!(api.holds(&path).await);

    let admin = github_user();
    let session = api.admin_session(&admin).await;
    let missing = support::store_name("sma");
    for (store, file, status) in [
        (missing.as_str(), encoded.as_str(), StatusCode::NOT_FOUND),
        (sme, "takes/missing.wav", StatusCode::NOT_FOUND),
        (sme, "%2E%2E/escape.wav", StatusCode::BAD_REQUEST),
    ] {
        let (answered, _) = api.delete(&session, store, file).await;
        assert_eq!(answered, status, "{store} {file}");
    }
    let (status, _) = api.delete(&session, sme, &encoded).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!api.holds(&path).await);

    assert_eq!(
        api.audited(&admin.login).await,
        [
            row("login", None, None),
            row("delete", Some(sme), Some(path.as_str())),
        ]
    );
}

// [spec:blobby:req:http.audit+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn unwritable_audit_withholds_links_sessions_deletes_and_stores() {
    let user = github_user();
    let session = blobby().await.admin_session(&user).await;
    let unreachable = pgorm::connect("postgresql://blobby@127.0.0.1:1/blobby".parse().unwrap());
    let api = blobby_auditing_to(unreachable).await;
    api.teams.join(ADMIN_TEAM, &user.login);
    api.verifier.issue("member", &user);
    let sme = api.sme.as_str();

    let (status, body) = api.sign_in("member").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.get("token").is_none());
    for (path, asked) in [
        (format!("/api/v1/stores/{sme}/links"), None),
        (
            format!("/api/v1/stores/{sme}/uploads"),
            Some(json!({ "path": "takes/one.wav" })),
        ),
    ] {
        let (status, body) = api.call(Method::POST, &path, Some(&session), asked).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(body["code"], "unavailable");
        assert!(body.get("url").is_none());
    }

    let kept = BlobPath::parse("takes/kept.wav").unwrap();
    api.put(&kept, b"RIFF kept").await;
    let (status, _) = api.delete(&session, sme, "takes/kept.wav").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(api.holds(&kept).await, "deleted without an audit row");

    let unmade = support::store_name("sma");
    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/stores",
            Some(&session),
            Some(json!({ "store": unmade })),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let listing = api.account.container_listing_link();
    let containers = Blobs::default().containers(&listing).await.unwrap();
    assert!(
        !containers.contains(&unmade.as_str().to_owned()),
        "created without an audit row"
    );

    let (status, _) = api
        .call(
            Method::DELETE,
            &format!("/api/v1/stores/{}", api.smj),
            Some(&session),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let containers = Blobs::default().containers(&listing).await.unwrap();
    assert!(
        containers.contains(&api.smj.as_str().to_owned()),
        "removed without an audit row"
    );
}

async fn upload(api: &Blobby, session: &str, store: &StoreName, path: &str, contents: &[u8]) {
    let (status, body) = api
        .call(
            Method::POST,
            &format!("/api/v1/stores/{store}/uploads"),
            Some(session),
            Some(json!({ "path": path })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, contents).unwrap();
    Blobs::default()
        .upload_file(&link(&body).0, &BlobPath::parse(path).unwrap(), &file)
        .await
        .unwrap();
}

// [spec:blobby:req:http.stores.create/test]
// [spec:blobby:req:http.stores.remove/test]
// [spec:blobby:req:http.audit+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn admins_create_and_remove_stores_with_audit_rows() {
    let api = blobby().await;
    let member = github_user();
    let member_session = api.member_session(&member).await;
    let admin = github_user();
    let session = api.admin_session(&admin).await;
    let sma = support::store_name("sma");
    let create = |session: String, store: Value| {
        let api = &api;
        async move {
            api.call(Method::POST, "/api/v1/stores", Some(&session), Some(store))
                .await
        }
    };

    let (status, _) = create(member_session.clone(), json!({ "store": sma })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for invalid in ["se", "Sma", "sma--x", "$logs"] {
        let (status, _) = create(session.clone(), json!({ "store": invalid })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    }
    let (status, body) = create(session.clone(), json!({ "store": api.sme })).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );

    let (status, body) = create(session.clone(), json!({ "store": sma })).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body,
        json!({ "store": sma.as_str(), "read": true, "upload": true, "delete": true })
    );
    let (_, stores) = api
        .call(Method::GET, "/api/v1/stores", Some(&member_session), None)
        .await;
    assert!(
        listed(&stores, &sma).is_some(),
        "the new store is listed at once"
    );
    let (status, _) = create(session.clone(), json!({ "store": sma })).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let remove = |session: String, store: String| {
        let api = &api;
        async move {
            api.call(
                Method::DELETE,
                &format!("/api/v1/stores/{store}"),
                Some(&session),
                None,
            )
            .await
        }
    };
    upload(&api, &member_session, &sma, "takes/one.wav", b"RIFF one").await;
    let (status, _) = remove(member_session.clone(), sma.to_string()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = remove(session.clone(), sma.to_string()).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    let (status, _) = api.delete(&session, sma.as_str(), "takes/one.wav").await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = remove(session.clone(), sma.to_string()).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, stores) = api
        .call(Method::GET, "/api/v1/stores", Some(&member_session), None)
        .await;
    assert!(
        listed(&stores, &sma).is_none(),
        "a removed store is gone at once"
    );
    let (status, _) = remove(session.clone(), sma.to_string()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    assert_eq!(
        api.audited(&admin.login).await,
        [
            row("login", None, None),
            row("create_store", Some(sma.as_str()), None),
            row("delete", Some(sma.as_str()), Some("takes/one.wav")),
            row("remove_store", Some(sma.as_str()), None),
        ]
    );
}

// [spec:blobby:def:stores/test]
// [spec:blobby:req:stores.listing/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn store_named_containers_are_listed_once_a_minute() {
    let account = support::azurite(support::AZURITE_KEY);
    let stores = Stores::default();
    let sme = support::store_name("sme");
    create_store(&account, &sme).await;
    let not_a_store = ContainerName::parse(&format!("9{}", support::store_name("x"))).unwrap();
    let creation = account.container_creation_link(&not_a_store);
    assert!(Blobs::default().create_container(&creation).await.unwrap());

    let names = |listed: Vec<blobby_server::stores::Store>| -> Vec<String> {
        listed
            .into_iter()
            .map(|store| store.name.to_string())
            .collect()
    };
    let listed = names(stores.list(&account).await.unwrap());
    assert!(listed.contains(&sme.to_string()));
    assert!(!listed.iter().any(|name| name == not_a_store.as_str()));
    let found = stores.find(&account, &sme).await.unwrap().unwrap();
    assert_eq!(found.container.as_str(), sme.as_str());

    let later = support::store_name("smj");
    create_store(&account, &later).await;
    assert!(
        !names(stores.list(&account).await.unwrap()).contains(&later.to_string()),
        "a listing is reused"
    );
    stores.forget();
    assert!(names(stores.list(&account).await.unwrap()).contains(&later.to_string()));

    let wrong_key = support::azurite(
        "bm90IHRoZSBhenVyaXRlIGtleSwgc28gZXZlcnkgc2lnbmF0dXJlIGlzIHdyb25nISEhISEhISEhISEhISEhIQ==",
    );
    assert!(Stores::default().list(&wrong_key).await.is_err());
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
