use std::{sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use dioxus::prelude::*;
use frosh::{
    App, Context, Document, Head,
    poem::{
        Request, Response,
        http::{StatusCode, header},
    },
};
use trapezia::{
    github::LoginBinding,
    web::cookie::{CookieConfig, clear_cookie_header, read_cookie, set_cookie_header},
};
use url::Url;

use crate::{
    api::{AppState, Session, caller},
    login::{BrowserLogin, LoginError, SESSION_LIFETIME, TokenVerifier},
    permissions::MembershipSource,
};

pub const SESSION_COOKIE: &str = "__Host-blobby-session";
const LOGIN_COOKIE: &str = "__Host-blobby-login";
const LOGIN_COOKIE_LIFETIME: Duration = Duration::from_secs(600);
const MAX_RETURN_TO_BYTES: usize = 1024;

const STYLE: &str = "
body { font-family: system-ui, sans-serif; max-width: 48rem; margin: 2rem auto; padding: 0 1rem; line-height: 1.5; }
header { display: flex; justify-content: space-between; align-items: center; border-bottom: 1px solid #ccc; margin-bottom: 1.5rem; }
header a { font-weight: bold; text-decoration: none; color: inherit; }
form { display: inline; }
";

type State<V, M> = Arc<AppState<V, M>>;

// [spec:blobby:def:web]
// [spec:blobby:req:web.login.finish]
pub fn session_cookie() -> CookieConfig {
    CookieConfig::new(SESSION_COOKIE)
        .expect("a valid cookie name")
        .max_age(SESSION_LIFETIME.to_std().expect("a positive lifetime"))
}

// [spec:blobby:req:web.login.start]
fn login_cookie() -> CookieConfig {
    CookieConfig::new(LOGIN_COOKIE)
        .expect("a valid cookie name")
        .max_age(LOGIN_COOKIE_LIFETIME)
}

/// A path on this site, which a redirect can follow without leaving it.
// [spec:blobby:req:web.login.start]
fn is_local_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && path.len() <= MAX_RETURN_TO_BYTES
        && !path.chars().any(char::is_control)
}

// [spec:blobby:def:web]
fn document<S>(_ctx: &Context<S>, children: Element) -> Element {
    rsx! {
        Document { lang: "en",
            head {
                meta { charset: "utf-8" }
                meta { name: "viewport", content: "width=device-width, initial-scale=1" }
                style { {STYLE} }
            }
            body {
                header {
                    a { href: "/", "blobby" }
                }
                main { {children} }
            }
        }
    }
}

fn page(title: &str, body: Element) -> Element {
    rsx! {
        Head {
            title { "{title} · blobby" }
        }
        {body}
    }
}

fn render<S: Clone + Send + Sync + 'static>(
    ctx: &Context<S>,
    status: StatusCode,
    title: &str,
    body: Element,
) -> Response {
    let mut response = ctx.render(page(title, body));
    response.set_status(status);
    response
}

fn failure<S: Clone + Send + Sync + 'static>(
    ctx: &Context<S>,
    status: StatusCode,
    message: &str,
) -> Response {
    let body = rsx! {
        h1 { "Something went wrong" }
        p { "{message}" }
        p { a { href: "/", "Back to blobby" } }
    };
    render(ctx, status, "Something went wrong", body)
}

fn see_other(location: &str) -> poem::ResponseBuilder {
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, location)
}

// [spec:blobby:req:web.home]
async fn home<V, M>(ctx: Context<State<V, M>>) -> Response
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let Ok(session) = caller(ctx.req()) else {
        let body = rsx! {
            h1 { "Speech data stores" }
            p { "Sign in with the GitHub account your language team knows you by." }
            p { a { href: "/auth/github", "Sign in with GitHub" } }
        };
        return render(&ctx, StatusCode::OK, "Sign in", body);
    };
    let stores = match ctx.state().permissions.stores(&session.data.login).await {
        Ok(stores) => stores,
        Err(error) => {
            tracing::warn!(target: "blobby::web", error = %error, "permissions unavailable");
            return failure(
                &ctx,
                StatusCode::SERVICE_UNAVAILABLE,
                "GitHub could not be asked which stores you may use. Try again shortly.",
            );
        }
    };
    let login = session.data.login.clone();
    let body = rsx! {
        p {
            "Signed in as {login} "
            form { method: "post", action: "/auth/logout",
                button { r#type: "submit", "Sign out" }
            }
        }
        h1 { "Your stores" }
        if stores.is_empty() {
            p { "You may not read any store." }
        }
        ul {
            for access in stores {
                li {
                    a { href: "/stores/{access.store}", "{access.store}" }
                }
            }
        }
    };
    render(&ctx, StatusCode::OK, "Stores", body)
}

// [spec:blobby:req:web.login.start]
async fn start_login<V, M>(ctx: Context<State<V, M>>) -> Response
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let mut random = [0u8; 32];
    if let Err(error) = getrandom::fill(&mut random) {
        tracing::warn!(target: "blobby::web", error = %error, "no randomness for a login binding");
        return failure(
            &ctx,
            StatusCode::SERVICE_UNAVAILABLE,
            "Sign-in is unavailable. Try again shortly.",
        );
    }
    let value = URL_SAFE_NO_PAD.encode(random);
    let binding = LoginBinding::new(value.as_bytes()).expect("43 bytes make a valid binding");
    let return_to = ctx
        .query_param("return_to")
        .filter(|path| is_local_path(path));
    match ctx.state().login.verifier.start(&binding, return_to).await {
        Ok(authorize) => see_other(authorize.as_str())
            .header(
                header::SET_COOKIE,
                set_cookie_header(&login_cookie(), &value).expect("Base64 is a valid cookie value"),
            )
            .finish(),
        Err(_) => failure(
            &ctx,
            StatusCode::SERVICE_UNAVAILABLE,
            "Sign-in is unavailable. Try again shortly.",
        ),
    }
}

// [spec:blobby:req:web.login.finish]
async fn finish_login<V, M>(ctx: Context<State<V, M>>) -> Response
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let incomplete = |ctx: &Context<State<V, M>>| {
        failure(
            ctx,
            StatusCode::BAD_REQUEST,
            "The sign-in did not complete. Start again from the blobby home page.",
        )
    };
    let (Some(state), Some(code)) = (ctx.query_param("state"), ctx.query_param("code")) else {
        return incomplete(&ctx);
    };
    let Some(binding) = read_cookie(ctx.req(), LOGIN_COOKIE)
        .and_then(|value| LoginBinding::new(value.as_bytes()).ok())
    else {
        return incomplete(&ctx);
    };
    let app = ctx.state().clone();
    let (response, return_to) = match app.login.finish_browser(&state, &code, &binding).await {
        Ok(signed_in) => signed_in,
        Err(LoginError::InvalidToken) => return incomplete(&ctx),
        Err(LoginError::NoStores) => {
            return failure(
                &ctx,
                StatusCode::FORBIDDEN,
                "Your GitHub account is not in a team that may use a blobby store. Ask your language team to add you.",
            );
        }
        Err(LoginError::UsernameTaken) => {
            return failure(
                &ctx,
                StatusCode::CONFLICT,
                "Your GitHub login is already the name of another blobby user. Ask an administrator for help.",
            );
        }
        Err(LoginError::Unavailable(_)) => {
            return failure(
                &ctx,
                StatusCode::SERVICE_UNAVAILABLE,
                "Sign-in is unavailable. Try again shortly.",
            );
        }
    };
    let id = match app.record_login(&response).await {
        Ok(id) => id,
        Err(error) => {
            tracing::warn!(target: "blobby::web", error = %error, "the login could not be audited");
            return failure(
                &ctx,
                StatusCode::SERVICE_UNAVAILABLE,
                "Sign-in is unavailable. Try again shortly.",
            );
        }
    };
    let location = return_to.filter(|path| is_local_path(path));
    see_other(location.as_deref().unwrap_or("/"))
        .header(
            header::SET_COOKIE,
            set_cookie_header(&session_cookie(), &id.to_string())
                .expect("a session id is a valid cookie value"),
        )
        .header(header::SET_COOKIE, clear_cookie_header(&login_cookie()))
        .finish()
}

/// Whether a browser sent `request` from this site, judged by `Sec-Fetch-Site` and `Origin`.
// [spec:blobby:req:web.logout]
fn from_this_site(request: &Request, public_url: &Url) -> bool {
    let headers = request.headers();
    let site = headers
        .get("sec-fetch-site")
        .map(|value| value.to_str().unwrap_or_default());
    if site.is_some_and(|site| !matches!(site, "same-origin" | "none")) {
        return false;
    }
    headers.get(header::ORIGIN).is_none_or(|origin| {
        origin.to_str().ok() == Some(public_url.origin().ascii_serialization().as_str())
    })
}

// [spec:blobby:req:web.logout]
async fn logout<V, M>(ctx: Context<State<V, M>>) -> Response
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    if !from_this_site(ctx.req(), &ctx.state().public_url) {
        return failure(
            &ctx,
            StatusCode::FORBIDDEN,
            "Sign out from the blobby page itself.",
        );
    }
    let session: Option<Session> = caller(ctx.req()).ok();
    if let Some(session) = session
        && ctx.state().login.logout(session.id).await.is_err()
    {
        return failure(
            &ctx,
            StatusCode::SERVICE_UNAVAILABLE,
            "Signing out is unavailable. Try again shortly.",
        );
    }
    see_other("/")
        .header(header::SET_COOKIE, clear_cookie_header(&session_cookie()))
        .finish()
}

// [spec:blobby:def:web]
pub fn app<V, M>(state: State<V, M>) -> App<State<V, M>>
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    App::with_state(state)
        .rsx_app_wrapper(document::<State<V, M>>)
        .get("/", home::<V, M>)
        .get("/auth/github", start_login::<V, M>)
        .get("/auth/github/callback", finish_login::<V, M>)
        .post("/auth/logout", logout::<V, M>)
}

#[cfg(test)]
mod tests {
    use super::*;

    // [spec:blobby:req:web.login.start/test]
    #[test]
    fn only_paths_on_this_site_are_returned_to() {
        for path in ["/", "/stores/sme", "/stores/sme?prefix=a%2Fb"] {
            assert!(is_local_path(path), "{path}");
        }
        for path in [
            "",
            "stores/sme",
            "//evil.example/",
            "/\\evil.example/",
            "https://evil.example/",
            "/a\nb",
        ] {
            assert!(!is_local_path(path), "{path:?}");
        }
        assert!(!is_local_path(&format!(
            "/{}",
            "a".repeat(MAX_RETURN_TO_BYTES)
        )));
    }

    // [spec:blobby:req:web.logout/test]
    #[test]
    fn logout_requests_must_come_from_this_site() {
        let public = Url::parse("https://blobby.example.org/").unwrap();
        let request = |headers: &[(&str, &str)]| {
            let mut builder = Request::builder();
            for (name, value) in headers {
                builder = builder.header(*name, *value);
            }
            builder.finish()
        };
        assert!(from_this_site(&request(&[]), &public));
        assert!(from_this_site(
            &request(&[
                ("origin", "https://blobby.example.org"),
                ("sec-fetch-site", "same-origin"),
            ]),
            &public
        ));
        assert!(!from_this_site(
            &request(&[("origin", "https://evil.example")]),
            &public
        ));
        assert!(!from_this_site(
            &request(&[("sec-fetch-site", "cross-site")]),
            &public
        ));
        assert!(!from_this_site(
            &request(&[("origin", "null"), ("sec-fetch-site", "same-site")]),
            &public
        ));
    }
}
