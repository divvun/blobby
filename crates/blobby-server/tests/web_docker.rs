use blobby_test_support as support;

use std::{collections::HashMap, sync::Mutex};

use blobby_core::{Blake3Hash, BlobPath};
use poem::{
    Response,
    http::{Method, StatusCode, header},
};
use support::{
    github_user,
    server::{ACCESS_TEAM, ADMIN_TEAM, Blobby, blobby, blobby_auditing_to, row},
};
use trapezia::{
    github::GitHubUser,
    user::{NewUser, PgUsers, UserStore as _},
    username::ascii::AsciiUsername,
};
use url::Url;

const SESSION: &str = "__Host-blobby-session";
const LOGIN: &str = "__Host-blobby-login";

/// Keeps the cookies the server sets, and sends them back, as a browser would.
#[derive(Default)]
struct Browser {
    cookies: Mutex<HashMap<String, String>>,
}

struct Page {
    status: StatusCode,
    location: Option<String>,
    set_cookies: Vec<String>,
    body: String,
}

impl Page {
    fn sets(&self, name: &str) -> Option<&str> {
        self.set_cookies
            .iter()
            .find(|cookie| cookie.starts_with(&format!("{name}=")))
            .map(String::as_str)
    }
}

impl Browser {
    async fn send(
        &self,
        blobby: &Blobby,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Page {
        self.send_with(blobby, method, path, headers, None).await
    }

    async fn send_with(
        &self,
        blobby: &Blobby,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        form: Option<String>,
    ) -> Page {
        let mut request = blobby.client.request(method, path);
        if let Some(form) = form {
            request = request
                .content_type("application/x-www-form-urlencoded")
                .body(form);
        }
        let cookies = self
            .cookies
            .lock()
            .unwrap()
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        if !cookies.is_empty() {
            request = request.header(header::COOKIE, cookies);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response: Response = request.send().await.0;
        let set_cookies: Vec<String> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_owned())
            .collect();
        for cookie in &set_cookies {
            let (pair, attributes) = cookie.split_once(';').unwrap_or((cookie, ""));
            let (name, value) = pair.split_once('=').unwrap();
            let mut jar = self.cookies.lock().unwrap();
            if attributes.contains("Max-Age=0") {
                jar.remove(name);
            } else {
                jar.insert(name.to_owned(), value.to_owned());
            }
        }
        Page {
            status: response.status(),
            location: response
                .headers()
                .get(header::LOCATION)
                .map(|value| value.to_str().unwrap().to_owned()),
            set_cookies,
            body: response.into_body().into_string().await.unwrap(),
        }
    }

    async fn get(&self, blobby: &Blobby, path: &str) -> Page {
        self.send(blobby, Method::GET, path, &[]).await
    }

    /// Submits a form of this site's pages, as a browser would, from this site.
    async fn submit(&self, blobby: &Blobby, path: &str, fields: &[(&str, &str)]) -> Page {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let from_here = [
            ("origin", "https://blobby.test"),
            ("sec-fetch-site", "same-origin"),
        ];
        self.send_with(blobby, Method::POST, path, &from_here, Some(form))
            .await
    }

    fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.lock().unwrap().get(name).cloned()
    }

    /// Starts a GitHub login, answering the `state` GitHub would send back.
    async fn start_login(&self, blobby: &Blobby, return_to: &str) -> String {
        let path = format!("/auth/github?return_to={return_to}");
        let page = self.get(blobby, &path).await;
        assert_eq!(page.status, StatusCode::SEE_OTHER);
        let authorize = Url::parse(page.location.as_deref().unwrap()).unwrap();
        authorize
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, state)| state.into_owned())
            .unwrap()
    }

    async fn finish_login(&self, blobby: &Blobby, state: &str, code: &str) -> Page {
        let path = format!("/auth/github/callback?state={state}&code={code}");
        self.get(blobby, &path).await
    }

    /// Signs `user` in through GitHub as a member of the access team.
    async fn sign_in(&self, blobby: &Blobby, user: &GitHubUser) -> Page {
        blobby.teams.join(ACCESS_TEAM, &user.login);
        let code = format!("code-{}", user.login);
        blobby.verifier.issue(&code, user);
        let state = self.start_login(blobby, "/").await;
        self.finish_login(blobby, &state, &code).await
    }
}

// [spec:blobby:def:web/test]
// [spec:blobby:req:web.login.start/test]
// [spec:blobby:req:web.login.finish+1/test]
// [spec:blobby:req:web.home+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn browser_logins_set_a_session_cookie() {
    let blobby = blobby().await;
    let sme = blobby.sme.as_str();
    let browser = Browser::default();
    let home = browser.get(&blobby, "/").await;
    assert_eq!(home.status, StatusCode::OK);
    assert!(home.body.starts_with("<!DOCTYPE html>"), "{}", home.body);
    assert!(home.body.contains("<title>Sign in · blobby</title>"));
    assert!(
        home.body.contains(r#"href="/auth/github""#),
        "{}",
        home.body
    );

    let user = github_user();
    blobby.teams.join(ACCESS_TEAM, &user.login);
    blobby.verifier.issue("code-member", &user);
    let page = browser
        .get(&blobby, &format!("/auth/github?return_to=/stores/{sme}"))
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert!(
        page.location
            .as_deref()
            .unwrap()
            .starts_with("https://github.test/login/oauth/authorize?state=")
    );
    let binding = page.sets(LOGIN).unwrap();
    assert!(
        binding.ends_with("; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=600"),
        "{binding}"
    );
    assert_eq!(browser.cookie(LOGIN).unwrap().len(), 43);

    let state = Url::parse(page.location.as_deref().unwrap())
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == "state")
        .unwrap()
        .1
        .into_owned();
    let page = browser.finish_login(&blobby, &state, "code-member").await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(page.location, Some(format!("/stores/{sme}")));
    let session = page.sets(SESSION).unwrap();
    assert!(
        session.ends_with("; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=2592000"),
        "{session}"
    );
    assert!(page.sets(LOGIN).unwrap().contains("Max-Age=0"));
    assert_eq!(
        blobby.audited(&user.login).await,
        [row("login", None, None)]
    );

    let home = browser.get(&blobby, "/").await;
    assert_eq!(home.status, StatusCode::OK);
    assert!(home.body.contains(&user.login), "{}", home.body);
    assert!(home.body.contains(r#"action="/auth/logout""#));
    for store in [&blobby.sme, &blobby.smj] {
        assert!(home.body.contains(&format!(r#"href="/stores/{store}""#)));
    }
    assert!(
        !home.body.contains(r#"action="/stores""#),
        "only admins may create stores"
    );

    let bearer = format!("trapezia_session.v1.{}", browser.cookie(SESSION).unwrap());
    let (status, stores) = blobby
        .call(Method::GET, "/api/v1/stores", Some(&bearer), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        stores["stores"]
            .as_array()
            .unwrap()
            .iter()
            .any(|access| access["store"] == sme)
    );
}

// [spec:blobby:req:web.login.start/test]
// [spec:blobby:req:web.login.finish+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn failed_browser_logins_set_no_session() {
    let blobby = blobby().await;
    let member = github_user();
    blobby.teams.join(ACCESS_TEAM, &member.login);
    blobby.verifier.issue("code-member", &member);

    let browser = Browser::default();
    let page = browser
        .finish_login(&blobby, "never-started", "code-member")
        .await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);

    let first = browser.start_login(&blobby, "/").await;
    let elsewhere = Browser::default();
    let second = elsewhere.start_login(&blobby, "/").await;
    let page = browser.finish_login(&blobby, &second, "code-member").await;
    assert_eq!(
        page.status,
        StatusCode::BAD_REQUEST,
        "another browser's login"
    );
    let page = browser.finish_login(&blobby, &first, "never-issued").await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);

    let outsider = github_user();
    blobby.verifier.issue("code-outsider", &outsider);
    let state = browser.start_login(&blobby, "/").await;
    let page = browser.finish_login(&blobby, &state, "code-outsider").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    let squatted = github_user();
    PgUsers::<AsciiUsername>::new(blobby.pool.clone(), "users")
        .create_user(NewUser::new(&squatted.login).unwrap())
        .await
        .unwrap();
    blobby.teams.join(ACCESS_TEAM, &squatted.login);
    blobby.verifier.issue("code-squatted", &squatted);
    let state = browser.start_login(&blobby, "/").await;
    let page = browser.finish_login(&blobby, &state, "code-squatted").await;
    assert_eq!(page.status, StatusCode::CONFLICT);
    assert!(browser.cookie(SESSION).is_none());

    let state = browser.start_login(&blobby, "//evil.example/").await;
    let page = browser.finish_login(&blobby, &state, "code-member").await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert_eq!(page.location.as_deref(), Some("/"));

    let unreachable = pgorm::connect("postgresql://blobby@127.0.0.1:1/blobby".parse().unwrap());
    let unaudited = blobby_auditing_to(unreachable).await;
    let browser = Browser::default();
    let page = browser.sign_in(&unaudited, &github_user()).await;
    assert_eq!(page.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(page.sets(SESSION).is_none());
}

// [spec:blobby:req:web.logout/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn signing_out_ends_the_session() {
    let blobby = blobby().await;
    let browser = Browser::default();
    let user = github_user();
    let page = browser.sign_in(&blobby, &user).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let bearer = format!("trapezia_session.v1.{}", browser.cookie(SESSION).unwrap());

    let forged = browser
        .send(
            &blobby,
            Method::POST,
            "/auth/logout",
            &[("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert!(browser.get(&blobby, "/").await.body.contains(&user.login));

    let page = browser
        .send(
            &blobby,
            Method::POST,
            "/auth/logout",
            &[
                ("origin", "https://blobby.test"),
                ("sec-fetch-site", "same-origin"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert_eq!(page.location.as_deref(), Some("/"));
    assert!(page.sets(SESSION).unwrap().contains("Max-Age=0"));
    assert!(browser.cookie(SESSION).is_none());
    let (status, _) = blobby
        .call(Method::GET, "/api/v1/stores", Some(&bearer), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the session ended");
}

// [spec:blobby:req:web.home+1/test]
// [spec:blobby:req:web.stores.create/test]
// [spec:blobby:req:web.stores.remove/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn admins_create_and_remove_stores_in_the_viewer() {
    let blobby = blobby().await;
    let member = Browser::default();
    member.sign_in(&blobby, &github_user()).await;
    let admin_user = github_user();
    blobby.teams.join(ADMIN_TEAM, &admin_user.login);
    let admin = Browser::default();
    admin.sign_in(&blobby, &admin_user).await;

    let home = admin.get(&blobby, "/").await;
    assert!(home.body.contains(r#"action="/stores""#), "{}", home.body);
    assert!(home.body.contains(r#"name="store""#));

    let sma = support::store_name("sma");
    let forged = admin
        .send_with(
            &blobby,
            Method::POST,
            "/stores",
            &[("origin", "https://evil.example")],
            Some(format!("store={sma}")),
        )
        .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    let page = member
        .submit(&blobby, "/stores", &[("store", sma.as_str())])
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = Browser::default()
        .submit(&blobby, "/stores", &[("store", sma.as_str())])
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert_eq!(page.location.as_deref(), Some("/auth/github"));
    for (name, status) in [
        ("se", StatusCode::BAD_REQUEST),
        (blobby.sme.as_str(), StatusCode::CONFLICT),
    ] {
        let page = admin.submit(&blobby, "/stores", &[("store", name)]).await;
        assert_eq!(page.status, status, "{name}");
        assert!(page.body.starts_with("<!DOCTYPE html>"), "{name}");
    }

    let page = admin
        .submit(&blobby, "/stores", &[("store", sma.as_str())])
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(page.location, Some(format!("/stores/{sma}")));
    let top = admin.get(&blobby, &format!("/stores/{sma}")).await;
    assert_eq!(top.status, StatusCode::OK);
    let remove = format!("/stores/{sma}/remove");
    assert!(
        top.body.contains(&format!(r#"action="{remove}""#)),
        "{}",
        top.body
    );
    let seen_by_member = member.get(&blobby, &format!("/stores/{sma}")).await;
    assert_eq!(seen_by_member.status, StatusCode::OK);
    assert!(
        !seen_by_member.body.contains(&remove),
        "only admins may remove"
    );
    blobby
        .put(&BlobPath::parse("a.wav").unwrap(), b"RIFF")
        .await;
    let full = admin.get(&blobby, &format!("/stores/{}", blobby.sme)).await;
    assert!(
        !full.body.contains("/remove"),
        "a store holding files offers no removal"
    );

    let page = member.submit(&blobby, &remove, &[]).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = admin
        .submit(&blobby, &format!("/stores/{}/remove", blobby.sme), &[])
        .await;
    assert_eq!(page.status, StatusCode::CONFLICT);
    let page = admin.submit(&blobby, &remove, &[]).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(page.location.as_deref(), Some("/"));
    let page = admin.submit(&blobby, &remove, &[]).await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);

    assert_eq!(
        blobby.audited(&admin_user.login).await,
        [
            row("login", None, None),
            row("create_store", Some(sma.as_str()), None),
            row("remove_store", Some(sma.as_str()), None),
        ]
    );
}

/// A browser signed in on another server, which shares this one's database. Here its user is in
/// no team.
async fn signed_in_elsewhere() -> Browser {
    let elsewhere = blobby().await;
    let browser = Browser::default();
    let page = browser.sign_in(&elsewhere, &github_user()).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    browser
}

/// The `href` of the first link whose text is `text`, as ndesign's `Link` draws it or as a
/// plain anchor, unescaped.
fn link_to(body: &str, text: &str) -> Option<String> {
    let text_at = body
        .find(&format!(">{text}</span></a>"))
        .or_else(|| body.find(&format!(">{text}</a>")))?;
    let start = body[..text_at].rfind("href=\"")? + "href=\"".len();
    let end = start + body[start..].find('"')?;
    Some(body[start..end].replace("&amp;", "&"))
}

// [spec:blobby:req:web.browse+2/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn stores_are_browsed_a_folder_at_a_time() {
    let blobby = blobby().await;
    let sme = blobby.sme.to_string();
    for (path, contents) in [
        ("a.wav", &b"RIFF"[..]),
        ("b.wav", b"RIFF"),
        ("notes.txt", b"notes"),
        ("takes/two.wav", &[0; 3000][..]),
        ("takes/2026/one.wav", b"RIFF"),
    ] {
        blobby.put(&BlobPath::parse(path).unwrap(), contents).await;
    }
    let browser = Browser::default();
    let page = browser.get(&blobby, &format!("/stores/{sme}/takes")).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert_eq!(
        page.location.as_deref(),
        Some(format!("/auth/github?return_to=%2Fstores%2F{sme}%2Ftakes").as_str())
    );

    let user = github_user();
    browser.sign_in(&blobby, &user).await;
    let top = browser.get(&blobby, &format!("/stores/{sme}")).await;
    assert_eq!(top.status, StatusCode::OK, "{}", top.body);
    assert!(top.body.contains(&format!("<title>{sme} · blobby</title>")));
    for name in ["a.wav", "b.wav", "notes.txt"] {
        assert!(link_to(&top.body, name).is_some(), "{name}: {}", top.body);
    }
    let notes_hash = Blake3Hash::of_reader(&b"notes"[..]).unwrap().to_string();
    assert!(top.body.contains(&format!(r#"title="{notes_hash}""#)));
    assert!(top.body.contains(r#"title="5 bytes">5 B<"#), "{}", top.body);
    assert!(
        !top.body.contains("takes/"),
        "the next page holds the folder"
    );

    assert_eq!(top.body.matches(r#"aria-current="page""#).count(), 1);
    assert!(
        top.body
            .contains(r#"aria-current="false" data-current="false"><span class="nd-link__content">More files</span></a>"#),
        "{}",
        top.body
    );
    let more = link_to(&top.body, "More files").unwrap();
    assert!(more.starts_with(&format!("/stores/{sme}?page=")), "{more}");
    let rest = browser.get(&blobby, &more).await;
    assert_eq!(rest.status, StatusCode::OK);
    assert!(!rest.body.contains("a.wav"));
    assert!(link_to(&rest.body, "More files").is_none());
    let takes = link_to(&rest.body, "takes/").unwrap();
    assert_eq!(takes, format!("/stores/{sme}/takes"));

    let folder = browser.get(&blobby, &takes).await;
    assert_eq!(folder.status, StatusCode::OK);
    assert!(
        folder
            .body
            .contains(&format!("<title>takes in {sme} · blobby</title>"))
    );
    assert_eq!(link_to(&folder.body, &sme), Some(format!("/stores/{sme}")));
    assert!(
        folder.body.contains(&format!(
            r#"href="/stores/{sme}/takes" aria-label="takes" aria-current="page""#
        )),
        "the folder's own crumb is the current page: {}",
        folder.body
    );
    assert!(
        !folder.body.contains(r#"aria-current=" "#),
        "no joined tokens"
    );
    assert_eq!(folder.body.matches(r#"aria-current="page""#).count(), 1);
    assert_eq!(
        link_to(&folder.body, "2026/").as_deref(),
        Some(format!("/stores/{sme}/takes/2026").as_str())
    );
    assert!(link_to(&folder.body, "two.wav").is_some());
    assert!(folder.body.contains(">2.9 KiB<"), "{}", folder.body);

    let deeper = browser
        .get(&blobby, &format!("/stores/{sme}/takes/2026/"))
        .await;
    assert!(link_to(&deeper.body, "one.wav").is_some());
    assert_eq!(
        link_to(&deeper.body, "takes").as_deref(),
        Some(format!("/stores/{sme}/takes").as_str())
    );

    let missing = support::store_name("sma");
    for (path, status) in [
        (format!("/stores/{missing}"), StatusCode::NOT_FOUND),
        ("/stores/NOT-A-STORE".to_owned(), StatusCode::NOT_FOUND),
        (format!("/stores/{sme}/nothing"), StatusCode::NOT_FOUND),
        (format!("/stores/{sme}/a%5Cb"), StatusCode::BAD_REQUEST),
    ] {
        let page = browser.get(&blobby, &path).await;
        assert_eq!(page.status, status, "{path}");
        assert!(page.body.starts_with("<!DOCTYPE html>"), "{path}");
    }
    let outsider = signed_in_elsewhere().await;
    let page = outsider.get(&blobby, &format!("/stores/{sme}")).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let shown = [&top.body, &rest.body, &folder.body, &deeper.body];
    assert!(
        shown.iter().all(|body| !body.contains("sig=")),
        "no link is shown"
    );
}

// [spec:blobby:req:web.playback+2/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn recordings_play_through_one_audited_blob_link() {
    let blobby = blobby().await;
    let sme = blobby.sme.to_string();
    let take = BlobPath::parse("takes/čállin 1.wav").unwrap();
    blobby.put(&take, b"RIFF take").await;
    blobby
        .put(&BlobPath::parse("takes/notes.txt").unwrap(), b"notes")
        .await;
    let address = format!("/files/{sme}/takes/%C4%8D%C3%A1llin%201.wav");

    let browser = Browser::default();
    let page = browser.get(&blobby, &address).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert!(page.location.as_deref().unwrap().starts_with(&format!(
        "/auth/github?return_to=%2Ffiles%2F{sme}%2Ftakes%2F"
    )));

    let user = github_user();
    browser.sign_in(&blobby, &user).await;
    let listing = browser.get(&blobby, &format!("/stores/{sme}/takes")).await;
    assert_eq!(listing.status, StatusCode::OK);
    assert_eq!(
        link_to(&listing.body, "čállin 1.wav").as_deref(),
        Some(address.as_str())
    );
    let player = format!(r#"controls=true preload="none" src="{address}">"#);
    assert!(listing.body.contains(&player), "{}", listing.body);
    assert_eq!(
        listing.body.matches("<audio").count(),
        1,
        "only audio plays"
    );

    let played = browser.get(&blobby, &address).await;
    assert_eq!(played.status, StatusCode::SEE_OTHER, "{}", played.body);
    let link = Url::parse(played.location.as_deref().unwrap()).unwrap();
    let pairs: HashMap<String, String> = link.query_pairs().into_owned().collect();
    assert_eq!((pairs["sr"].as_str(), pairs["sp"].as_str()), ("b", "r"));
    let fetched = reqwest::get(link).await.unwrap();
    assert_eq!(fetched.status(), reqwest::StatusCode::OK);
    assert_eq!(fetched.bytes().await.unwrap().as_ref(), b"RIFF take");
    assert_eq!(
        blobby.audited(&user.login).await,
        [
            row("login", None, None),
            row("read_link", Some(&sme), Some("takes/čállin 1.wav"))
        ]
    );

    let outsider = signed_in_elsewhere().await;
    let page = outsider.get(&blobby, &address).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = browser
        .get(&blobby, &format!("/files/{sme}/a%5Cb.wav"))
        .await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);

    let unreachable = pgorm::connect("postgresql://blobby@127.0.0.1:1/blobby".parse().unwrap());
    let unaudited = blobby_auditing_to(unreachable).await;
    unaudited.teams.join(ACCESS_TEAM, &user.login);
    let page = browser.get(&unaudited, &address).await;
    assert_eq!(
        page.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "same sessions, no audit"
    );
    assert!(page.location.is_none());
}

// [spec:blobby:req:web.theme+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn pages_load_their_look_from_the_server() {
    let blobby = blobby().await;
    let home = Browser::default().get(&blobby, "/").await;
    assert!(home.body.contains(r#"class="nd-nav-bar"#), "{}", home.body);
    assert!(
        !home.body.contains("=\"http"),
        "nothing loads from another site"
    );

    let marker = r#"<link rel="stylesheet" href=""#;
    let sheets: Vec<&str> = home
        .body
        .match_indices(marker)
        .map(|(at, _)| {
            let start = at + marker.len();
            &home.body[start..start + home.body[start..].find('"').unwrap()]
        })
        .collect();
    assert_eq!(sheets.len(), 3, "{}", home.body);
    assert!(
        sheets[2].starts_with("/assets/blobby/page.css?"),
        "{sheets:?}"
    );
    let mut fonts = Vec::new();
    for sheet in sheets {
        assert!(sheet.starts_with("/assets/"), "{sheet}");
        assert!(sheet.contains("?__frosh="), "{sheet} is fingerprinted");
        let response = blobby.client.get(sheet).send().await;
        response.assert_status_is_ok();
        response.assert_content_type("text/css; charset=utf-8");
        response.assert_header("cache-control", "public, max-age=31536000, immutable");
        let css = response.0.into_body().into_string().await.unwrap();
        for (at, _) in css.match_indices("url(\"./fonts/") {
            let start = at + "url(\"./".len();
            fonts.push(css[start..start + css[start..].find('"').unwrap()].to_owned());
        }
    }
    assert!(
        fonts.iter().any(|font| font.starts_with("fonts/inter-")),
        "{fonts:?}"
    );
    assert!(
        fonts
            .iter()
            .any(|font| font.starts_with("fonts/noto-sans-")),
        "{fonts:?}"
    );
    for font in fonts {
        let response = blobby
            .client
            .get(format!("/assets/ndesign/{font}"))
            .send()
            .await;
        response.assert_status_is_ok();
        response.assert_content_type("font/woff2");
    }
}
