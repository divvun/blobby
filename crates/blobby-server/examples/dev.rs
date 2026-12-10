//! blobby on this machine, for trying it by hand: the whole server over the PostgreSQL and Azurite
//! that `scripts/dev.sh` starts, with a stand-in for GitHub that approves every login as one user
//! in the `sme` team, and among the administrators when `BLOBBY_DEV_ADMIN` is `1`. Never point it
//! at real data.

use std::{net::SocketAddr, process::ExitCode, sync::Arc};

use blobby_azure::{Account, Blobs, ContainerName};
use blobby_core::{StoreName, api::ServerInfo};
use blobby_server::{
    api::AppState,
    audit::Audit,
    config::StoreConfig,
    login::{Login, Sessions},
    permissions::TeamPermissions,
    server, startup,
};
use blobby_test_support::{AZURITE_ACCOUNT, AZURITE_KEY, FakeTeams, FakeVerifier};
use jiff::SignedDuration;
use poem::{
    EndpointExt as _, IntoResponse as _, Request, Response, Route, Server, get, handler,
    http::StatusCode,
    listener::{Acceptor as _, Listener as _, TcpListener},
    post,
    web::Json,
};
use serde_json::{Value, json};
use trapezia::github::{GitHubUser, GitHubUserId};
use url::Url;

const CODE: &str = "dev-code";
const TOKEN: &str = "dev-token";

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn store(name: &str) -> StoreConfig {
    StoreConfig {
        name: StoreName::parse(name).unwrap(),
        container: ContainerName::parse(&format!("dev-{name}")).unwrap(),
        team: format!("speech-{name}"),
    }
}

/// GitHub's device flow, approving at once.
#[handler]
fn device_code(base: poem::web::Data<&Url>) -> Json<Value> {
    Json(json!({
        "device_code": "dev-device",
        "user_code": "DEV-0000",
        "verification_uri": base.join("dev/github/login/device").unwrap(),
        "expires_in": 900,
        "interval": 1,
    }))
}

#[handler]
fn access_token() -> Json<Value> {
    Json(json!({ "access_token": TOKEN, "token_type": "bearer", "scope": "" }))
}

#[handler]
fn device_page() -> Response {
    "This stand-in for GitHub has already approved the code. Go back to your terminal."
        .into_response()
}

/// GitHub's authorize page, sending the browser straight back as if the person had approved.
#[handler]
fn authorize(request: &Request) -> Response {
    let state = request
        .uri()
        .query()
        .and_then(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "state")
                .map(|(_, state)| state.into_owned())
        })
        .unwrap_or_default();
    let back: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("state", &state)
        .append_pair("code", CODE)
        .finish();
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header("location", format!("/auth/github/callback?{back}"))
        .finish()
}

/// The stand-in for GitHub's device flow and authorize page, below `base`'s `dev/github/`.
fn github(base: Url) -> impl poem::Endpoint {
    Route::new()
        .at("/login/device/code", post(device_code))
        .at("/login/oauth/access_token", post(access_token))
        .at("/login/device", get(device_page))
        .at("/login/oauth/authorize", get(authorize))
        .data(base)
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let listen: SocketAddr = setting("BLOBBY_DEV_LISTEN", "127.0.0.1:0").parse()?;
    let acceptor = TcpListener::bind(listen).into_acceptor().await?;
    let address = *acceptor.local_addr()[0]
        .as_socket_addr()
        .ok_or("the listener has no IP address")?;
    let base = Url::parse(&format!("http://{address}/"))?;
    let login = setting("BLOBBY_DEV_LOGIN", "dev");
    let pool = startup::connect_database(&std::env::var("DATABASE_URL")?)?;
    let account = Account::new(
        AZURITE_ACCOUNT,
        AZURITE_KEY,
        Some(Url::parse(&std::env::var("AZURITE_BLOB_URL")?)?),
    )?;
    let stores = vec![store("sme"), store("smj")];
    startup::ensure_containers(&account, &stores).await?;

    let user = GitHubUser {
        id: GitHubUserId::new(1).unwrap(),
        login: login.clone(),
        name: None,
    };
    let verifier =
        FakeVerifier::default().authorizing_at(base.join("dev/github/login/oauth/authorize")?);
    verifier.issue(CODE, &user);
    verifier.issue(TOKEN, &user);
    let admin = setting("BLOBBY_DEV_ADMIN", "0") == "1";
    let teams = FakeTeams::default();
    teams.join("speech-sme", &login);
    if admin {
        teams.join("speech-admins", &login);
    }
    let permissions = Arc::new(TeamPermissions::new(
        teams,
        "dev".to_owned(),
        "speech-admins".to_owned(),
        stores.clone(),
    ));
    let sessions = Arc::new(Sessions::new(pool.clone(), "sessions"));
    let state = Arc::new(AppState {
        login: Login::new(
            verifier,
            permissions.clone(),
            pool.clone(),
            sessions.clone(),
        ),
        permissions,
        sessions,
        account,
        stores,
        link_lifetime: SignedDuration::from_mins(60),
        audit: Audit::new(pool),
        info: ServerInfo {
            github_client_id: "dev".to_owned(),
            github_url: base.join("dev/github/")?,
        },
        blobs: Blobs::default(),
        public_url: base.clone(),
    });

    let app = Route::new()
        .nest("/dev/github", github(base.clone()))
        .nest("/", server::app(state));
    let who = if admin {
        format!("{login}, an administrator, who may read, upload, and delete in `sme` and `smj`")
    } else {
        format!(
            "{login}, a member of the `sme` team, who may read and upload there but delete \
             nothing and not read `smj`; set BLOBBY_DEV_ADMIN=1 to be an administrator"
        )
    };
    let server = base.as_str().trim_end_matches('/');
    eprintln!(
        "
blobby is serving {base} as {who}.
  Web viewer: open {base} in Chrome or Firefox and sign in.
  CLI, in another terminal:
    cargo install --path crates/blobby-cli
    export BLOBBY_CONFIG_DIR=\"$(mktemp -d)\"
    blobby login --server {server}
    blobby upload sme <files or folders>
Stop with Ctrl-C; the containers and everything stored in them are removed.
"
    );
    Server::new_with_acceptor(acceptor).run(app).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("blobby dev server: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use poem::test::TestClient;

    use super::*;

    fn client() -> TestClient<impl poem::Endpoint> {
        TestClient::new(github(Url::parse("http://localhost:8080/").unwrap()))
    }

    #[tokio::test]
    async fn the_device_flow_approves_at_once() {
        let client = client();
        let code = client.post("/login/device/code").send().await;
        code.assert_status_is_ok();
        let code: Value = code.json().await.value().deserialize();
        assert_eq!(
            code["verification_uri"],
            "http://localhost:8080/dev/github/login/device"
        );
        assert_eq!(code["interval"], 1);
        let token = client.post("/login/oauth/access_token").send().await;
        let token: Value = token.json().await.value().deserialize();
        assert_eq!(token["access_token"], TOKEN);
    }

    #[tokio::test]
    async fn authorizing_sends_the_browser_back_with_its_state() {
        let response = client()
            .get("/login/oauth/authorize?state=a%20b&client_id=dev")
            .send()
            .await;
        response.assert_status(StatusCode::SEE_OTHER);
        response.assert_header("location", "/auth/github/callback?state=a+b&code=dev-code");
    }

    #[tokio::test]
    async fn the_stand_in_invents_no_state_and_explains() {
        let client = client();
        let response = client.get("/login/oauth/authorize").send().await;
        response.assert_status(StatusCode::SEE_OTHER);
        response.assert_header("location", "/auth/github/callback?state=&code=dev-code");
        let page = client.get("/login/device").send().await;
        page.assert_status_is_ok();
        let text = page.0.into_body().into_string().await.unwrap();
        assert!(text.contains("already approved"), "{text}");
    }
}
