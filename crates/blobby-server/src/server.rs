use std::sync::Arc;

use poem::{Endpoint, EndpointExt as _, Response, Route};
use trapezia::web::session::{SessionMiddleware, SessionMiddlewareConfig};

use crate::{
    api::{self, AppState},
    login::{BrowserLogin, TokenVerifier},
    permissions::MembershipSource,
    web,
};

/// The API and the web viewer, which find sessions through the same middleware, and the
/// viewer's stylesheets and fonts.
// [spec:blobby:def:web]
// [spec:blobby:req:web.theme]
// [spec:blobby:req:http.auth]
pub fn app<V, M>(state: Arc<AppState<V, M>>) -> impl Endpoint<Output = Response>
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let sessions = SessionMiddleware::new(
        state.sessions.clone(),
        SessionMiddlewareConfig {
            cookie: web::session_cookie(),
            accept_bearer: true,
            ..SessionMiddlewareConfig::default()
        },
    );
    let pages = Route::new()
        .nest_no_strip("/api", api::routes(state.clone()))
        .nest("/", web::app(state).into_endpoint())
        .with(sessions);
    // The look is served on its own, so its file checks see only asset paths and asset
    // requests need no session.
    Route::new()
        .nest_no_strip("/assets/ndesign", web::assets_app().into_endpoint())
        .nest("/", pages)
}
