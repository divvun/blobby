use std::{
    collections::{HashMap, VecDeque},
    process::Command,
    sync::{Arc, Mutex},
};

use blobby_cli::{CliError, device::DeviceError, login, logout, session::SessionStore};
use jiff::{SignedDuration, Timestamp};
use poem::{
    Request, Response, Route, Server,
    endpoint::make,
    get,
    http::StatusCode,
    listener::{Acceptor as _, Listener as _, TcpListener},
    post,
};
use secrecy::SecretString;
use serde_json::{Value, json};
use url::Url;

const CLIENT_ID: &str = "Iv1.blobby-cli-test";
const GITHUB_TOKEN: &str = "gho_granted_through_the_device";

/// Stands in for both GitHub's device flow and a blobby server, and records what it was sent.
struct Fake {
    code_reply: Value,
    token_replies: Mutex<VecDeque<Value>>,
    sign_out: (StatusCode, Value),
    code_requests: Mutex<Vec<HashMap<String, String>>>,
    polls: Mutex<Vec<HashMap<String, String>>>,
    github_tokens: Mutex<Vec<String>>,
    sign_outs: Mutex<Vec<Option<String>>>,
}

impl Fake {
    fn new(code_reply: Value, token_replies: impl IntoIterator<Item = Value>) -> Self {
        Self {
            code_reply,
            token_replies: Mutex::new(token_replies.into_iter().collect()),
            sign_out: (StatusCode::NO_CONTENT, Value::Null),
            code_requests: Mutex::default(),
            polls: Mutex::default(),
            github_tokens: Mutex::default(),
            sign_outs: Mutex::default(),
        }
    }

    fn signing_out_with(mut self, status: StatusCode, body: Value) -> Self {
        self.sign_out = (status, body);
        self
    }
}

fn code(expires_in: u64, interval: u64) -> Value {
    json!({
        "device_code": "the-device-code",
        "user_code": "WDJB-MJHT",
        "verification_uri": "https://github.com/login/device",
        "expires_in": expires_in,
        "interval": interval,
    })
}

fn pending() -> Value {
    json!({ "error": "authorization_pending" })
}

fn reply(status: StatusCode, body: &Value) -> Response {
    let builder = Response::builder().status(status);
    if body.is_null() {
        return builder.finish();
    }
    builder
        .content_type("application/json")
        .body(body.to_string())
}

async fn form(mut request: Request) -> HashMap<String, String> {
    let body = request.take_body().into_vec().await.unwrap();
    url::form_urlencoded::parse(&body).into_owned().collect()
}

/// Serves `fake` on a loopback port, answering the blobby server's base URL.
async fn serve(fake: Fake) -> (Url, Arc<Fake>) {
    let fake = Arc::new(fake);
    let acceptor = TcpListener::bind("127.0.0.1:0")
        .into_acceptor()
        .await
        .unwrap();
    let address = *acceptor.local_addr()[0].as_socket_addr().unwrap();
    let base = Url::parse(&format!("http://{address}/")).unwrap();
    let github = base.join("github/").unwrap();

    let info = make(move |_| {
        let github = github.clone();
        async move {
            reply(
                StatusCode::OK,
                &json!({ "github_client_id": CLIENT_ID, "github_url": github }),
            )
        }
    });
    let f = fake.clone();
    let device_code = make(move |request| {
        let fake = f.clone();
        async move {
            let sent = form(request).await;
            fake.code_requests.lock().unwrap().push(sent);
            reply(StatusCode::OK, &fake.code_reply)
        }
    });
    let f = fake.clone();
    let access_token = make(move |request| {
        let fake = f.clone();
        async move {
            let sent = form(request).await;
            fake.polls.lock().unwrap().push(sent);
            let next = fake.token_replies.lock().unwrap().pop_front();
            reply(StatusCode::OK, &next.unwrap_or_else(pending))
        }
    });
    let f = fake.clone();
    let sign_in = make(move |mut request| {
        let fake = f.clone();
        async move {
            let body: Value = request.take_body().into_json().await.unwrap();
            let token = body["github_token"].as_str().unwrap().to_owned();
            fake.github_tokens.lock().unwrap().push(token.clone());
            if token != GITHUB_TOKEN {
                return reply(
                    StatusCode::UNAUTHORIZED,
                    &json!({ "code": "unauthorized", "message": "not a token" }),
                );
            }
            let expires_at = Timestamp::now() + SignedDuration::from_hours(720);
            reply(
                StatusCode::OK,
                &json!({
                    "token": "trapezia_session.v1.0b3a4f1e-1f6e-4c55-9c39-6a1f0d3c2b10",
                    "login": "octocat",
                    "expires_at": expires_at,
                }),
            )
        }
    });
    let f = fake.clone();
    let sign_out = make(move |request: Request| {
        let fake = f.clone();
        async move {
            let bearer = request
                .headers()
                .get("authorization")
                .map(|value| value.to_str().unwrap().to_owned());
            fake.sign_outs.lock().unwrap().push(bearer);
            reply(fake.sign_out.0, &fake.sign_out.1)
        }
    });

    let app = Route::new()
        .at("/api/v1/info", get(info))
        .at("/github/login/device/code", post(device_code))
        .at("/github/login/oauth/access_token", post(access_token))
        .at("/api/v1/session", post(sign_in).delete(sign_out));
    tokio::spawn(Server::new_with_acceptor(acceptor).run(app));
    (base, fake)
}

fn signed_in_to(sessions: &SessionStore, server: &Url) {
    sessions
        .save(&blobby_cli::session::StoredSession {
            server: server.clone(),
            token: SecretString::from("trapezia_session.v1.stored"),
            login: "octocat".to_owned(),
            expires_at: Timestamp::now() + SignedDuration::from_hours(1),
        })
        .unwrap();
}

// [spec:blobby:req:cli.login.device/test]
// [spec:blobby:req:cli.login.exchange/test]
// [spec:blobby:req:cli.session.file/test]
#[tokio::test]
async fn device_login_stores_a_private_session() {
    let (server, fake) = serve(Fake::new(
        code(900, 1),
        [
            pending(),
            json!({ "error": "slow_down", "interval": 1 }),
            json!({ "access_token": GITHUB_TOKEN, "token_type": "bearer" }),
        ],
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let sessions = SessionStore::new(dir.path().join("blobby"));
    let mut out = Vec::new();

    let session = login(
        &reqwest::Client::new(),
        &sessions,
        Some(server.clone()),
        &mut out,
    )
    .await
    .unwrap();
    assert_eq!(session.login, "octocat");

    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("https://github.com/login/device"), "{out}");
    assert!(out.contains("WDJB-MJHT"), "{out}");
    assert!(!out.contains(GITHUB_TOKEN));
    assert_eq!(
        fake.code_requests.lock().unwrap()[0]["client_id"],
        CLIENT_ID
    );
    let polls = fake.polls.lock().unwrap();
    assert_eq!(polls.len(), 3);
    for poll in polls.iter() {
        assert_eq!(poll["client_id"], CLIENT_ID);
        assert_eq!(poll["device_code"], "the-device-code");
        assert_eq!(
            poll["grant_type"],
            "urn:ietf:params:oauth:grant-type:device_code"
        );
    }
    assert_eq!(*fake.github_tokens.lock().unwrap(), [GITHUB_TOKEN]);

    let stored = std::fs::read_to_string(sessions.path()).unwrap();
    assert!(!stored.contains(GITHUB_TOKEN));
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["server"], server.as_str());
    assert_eq!(stored["login"], "octocat");
    assert!(
        stored["token"]
            .as_str()
            .unwrap()
            .starts_with("trapezia_session.v1.")
    );
    assert!(stored["expires_at"].is_string());
    assert_eq!(sessions.current().unwrap().login, "octocat");
}

// [spec:blobby:req:cli.login.device/test]
#[tokio::test]
async fn refused_device_logins_store_nothing() {
    let cases = [
        (code(900, 1), json!({ "error": "access_denied" })),
        (code(900, 1), json!({ "error": "expired_token" })),
        (
            code(900, 1),
            json!({ "error": "incorrect_device_code", "error_description": "The code is wrong" }),
        ),
        (code(1, 1), pending()),
        (code(900, 0), pending()),
        (code(7200, 5), pending()),
    ];
    let attempts = cases
        .into_iter()
        .map(|(code_reply, poll_reply)| async move {
            let (server, fake) = serve(Fake::new(code_reply, [poll_reply])).await;
            let dir = tempfile::tempdir().unwrap();
            let sessions = SessionStore::new(dir.path().to_owned());
            let result = login(
                &reqwest::Client::new(),
                &sessions,
                Some(server),
                &mut Vec::new(),
            )
            .await;
            assert!(fake.github_tokens.lock().unwrap().is_empty());
            assert!(sessions.load().unwrap().is_none());
            result.err().map(|error| match error {
                CliError::Device(error) => error,
                other => panic!("{other}"),
            })
        });
    let errors = futures_util::future::join_all(attempts).await;
    assert!(matches!(errors[0], Some(DeviceError::Denied)));
    assert!(matches!(errors[1], Some(DeviceError::Expired)));
    assert!(matches!(&errors[2], Some(DeviceError::Refused(why)) if why == "The code is wrong"));
    assert!(matches!(errors[3], Some(DeviceError::Expired)));
    assert!(matches!(errors[4], Some(DeviceError::Malformed)));
    assert!(matches!(errors[5], Some(DeviceError::Malformed)));
}

// [spec:blobby:req:cli.logout/test]
#[tokio::test]
async fn logout_ends_the_session_and_forgets_it() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = SessionStore::new(dir.path().to_owned());
    let http = reqwest::Client::new();
    let mut out = Vec::new();
    logout(&http, &sessions, None, &mut out).await.unwrap();

    let ended = Fake::new(code(900, 1), []);
    let already_ended = Fake::new(code(900, 1), []).signing_out_with(
        StatusCode::UNAUTHORIZED,
        json!({ "code": "unauthorized", "message": "sign in with `blobby login`" }),
    );
    for fake in [ended, already_ended] {
        let (server, fake) = serve(fake).await;
        signed_in_to(&sessions, &server);
        logout(&http, &sessions, None, &mut out).await.unwrap();
        assert_eq!(
            *fake.sign_outs.lock().unwrap(),
            [Some("Bearer trapezia_session.v1.stored".to_owned())]
        );
        assert!(sessions.load().unwrap().is_none());
    }

    let (server, _) = serve(Fake::new(code(900, 1), []).signing_out_with(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "code": "unavailable", "message": "blobby is unavailable" }),
    ))
    .await;
    signed_in_to(&sessions, &server);
    assert!(logout(&http, &sessions, None, &mut out).await.is_err());
    assert!(sessions.load().unwrap().is_some(), "kept for a retry");

    signed_in_to(&sessions, &Url::parse("http://127.0.0.1:1/").unwrap());
    logout(&http, &sessions, None, &mut out).await.unwrap();
    assert!(sessions.load().unwrap().is_none());

    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("You are not signed in"), "{out}");
    assert!(out.contains("stays valid on the server"), "{out}");
}

// [spec:blobby:def:cli/test]
#[test]
fn the_binary_reports_failures_with_its_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let blobby = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_blobby"));
        command
            .env("BLOBBY_CONFIG_DIR", dir.path())
            .env_remove("BLOBBY_SERVER");
        command
    };

    let logout = blobby().arg("logout").output().unwrap();
    assert!(logout.status.success());
    assert!(String::from_utf8_lossy(&logout.stderr).contains("You are not signed in"));

    let login = blobby().arg("login").output().unwrap();
    assert!(!login.status.success());
    let stderr = String::from_utf8_lossy(&login.stderr);
    assert!(stderr.starts_with("blobby: "), "{stderr}");
    assert!(stderr.contains("--server"), "{stderr}");

    let plaintext = blobby()
        .args(["login", "--server", "http://blobby.example.org/"])
        .output()
        .unwrap();
    assert!(!plaintext.status.success());
    assert!(String::from_utf8_lossy(&plaintext.stderr).contains("not https"));
}
