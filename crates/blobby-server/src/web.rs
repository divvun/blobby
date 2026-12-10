use std::{sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use blobby_azure::{Access, content_type};
use blobby_core::api::StoreAccess;
use blobby_core::{BlobPath, StoreName};
use dioxus::prelude::*;
use frosh::{
    App, AssetManifest, Context, Document, EmbeddedAssets, Head,
    poem::{
        Request, Response,
        http::{StatusCode, header},
    },
};
use jiff::Timestamp;
use ndesign_dioxus::{
    Alert, AlertTone, Badge, BadgeTone, Breadcrumb, ButtonHierarchy, ButtonSize, ButtonTone,
    ButtonTreatment, Card, CardSize, Divider, EmptyState, Grid, GridColumns, GridGap, Link,
    LinkSize, LinkTreatment, NavBar, NdTrack, NdTrackSize, Screen, ScreenContentWidth, Stack,
    StackDirection, StackGap, Stat, StatAlign, StatSize, StatTone, Table, TableCell,
    TableCellAlign, TableHeaderCell, TableHeaderCellAlign, TableRow, Text, TextElement, TextKind,
};
use trapezia::{
    github::LoginBinding,
    web::cookie::{CookieConfig, clear_cookie_header, read_cookie, set_cookie_header},
};
use url::{Url, form_urlencoded};

use crate::{
    api::{AppState, OWN_LINK_LIFETIME, Session, caller},
    audit::Action,
    config::StoreConfig,
    login::{BrowserLogin, LoginError, SESSION_LIFETIME, TokenVerifier},
    permissions::MembershipSource,
};

pub const SESSION_COOKIE: &str = "__Host-blobby-session";
const LOGIN_COOKIE: &str = "__Host-blobby-login";
const LOGIN_COOKIE_LIFETIME: Duration = Duration::from_secs(600);
const MAX_RETURN_TO_BYTES: usize = 1024;

include!(concat!(env!("OUT_DIR"), "/ndesign_assets.rs"));

/// Where the vendored ndesign package's stylesheets and fonts are served.
const ASSET_ROOT: &str = "assets/ndesign";
const PAGE_CSS_PATH: &str = "assets/blobby/page.css";
const PAGE_CSS: &str = include_str!("../assets/page.css");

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

/// The vendored ndesign package's stylesheets and fonts, below `/assets/ndesign/`, and blobby's
/// own page stylesheet, from the binary itself.
// [spec:blobby:req:web.theme+1]
pub(crate) fn assets() -> EmbeddedAssets {
    NDESIGN_ASSETS
        .iter()
        .fold(EmbeddedAssets::default(), |assets, (path, bytes)| {
            assets.insert(format!("{ASSET_ROOT}/{path}"), bytes)
        })
        .insert(PAGE_CSS_PATH, PAGE_CSS.as_bytes())
}

/// Serves the stylesheets and fonts below `/assets/`, with ETags, and for good to a request that
/// names their fingerprint.
// [spec:blobby:req:web.theme+1]
pub fn assets_app() -> App<()> {
    App::with_state(()).with(frosh::static_files_embedded(assets()))
}

/// The classes ndesign's `Button` gives a button of these presentation props, for the
/// elements `Button` cannot be: it only ever renders `type="button"`, while signing out takes a
/// form that submits and signing in a link.
// [spec:blobby:req:web.theme+1]
fn button_class(
    hierarchy: ButtonHierarchy,
    treatment: ButtonTreatment,
    tone: ButtonTone,
    size: ButtonSize,
) -> String {
    format!(
        "nd-button nd-button--hierarchy-{} nd-button--treatment-{} nd-button--size-{} \
         nd-button--tone-{}",
        hierarchy.class_suffix(),
        treatment.class_suffix(),
        size.class_suffix(),
        tone.class_suffix(),
    )
}

/// The classes ndesign's `Link` gives a plain link. The next page of a listing shares the
/// listing's path, so it says `aria-current="false"` itself, which `Link` cannot.
// [spec:blobby:req:web.browse+1]
fn more_link_class() -> String {
    format!(
        "nd-link nd-link--size-{} nd-link--treatment-{}",
        LinkSize::Md.class_suffix(),
        LinkTreatment::Plain.class_suffix(),
    )
}

// [spec:blobby:req:web.theme+1]
// [spec:blobby:req:web.home]
fn navigation(signed_in: Option<String>) -> Element {
    let cta = signed_in.map(|login| {
        rsx! {
            div { class: "blobby-account",
                span { class: "blobby-account__login", "{login}" }
                form { method: "post", action: "/auth/logout",
                    button {
                        r#type: "submit",
                        class: button_class(
                            ButtonHierarchy::Secondary,
                            ButtonTreatment::Outline,
                            ButtonTone::Neutral,
                            ButtonSize::Sm,
                        ),
                        span { class: "nd-button__label", "Sign out" }
                    }
                }
            }
        }
    });
    rsx! {
        NavBar { brand: "blobby", cta: cta.unwrap_or_else(VNode::empty) }
    }
}

// [spec:blobby:def:web]
// [spec:blobby:req:web.theme+1]
fn document<S: Clone + Send + Sync + 'static>(ctx: &Context<S>, children: Element) -> Element {
    let stylesheets = [
        format!("/{ASSET_ROOT}/ndesign.css"),
        format!("/{ASSET_ROOT}/modules.css"),
        format!("/{PAGE_CSS_PATH}"),
    ]
    .map(|sheet| ctx.asset(&sheet));
    let signed_in = caller(ctx.req()).ok().map(|session| session.data.login);
    rsx! {
        Document { lang: "en",
            head {
                meta { charset: "utf-8" }
                meta { name: "viewport", content: "width=device-width, initial-scale=1" }
                for href in stylesheets {
                    link { rel: "stylesheet", href: "{href}" }
                }
            }
            body {
                Screen {
                    content_width: ScreenContentWidth::Wide,
                    header: navigation(signed_in),
                    div { class: "blobby-page", {children} }
                }
            }
        }
    }
}

/// A page's title row, as ndesign's dashboard recipe opens: the breadcrumb that leads to it, the
/// title, and one line about what the page shows.
// [spec:blobby:req:web.theme+1]
fn title_row(crumbs: Element, title: &str, detail: &str) -> Element {
    rsx! {
        div { class: "blobby-title",
            {crumbs}
            Text { kind: TextKind::H1, element: TextElement::H1, content: "{title}" }
            Text { kind: TextKind::Small, content: "{detail}" }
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
        div { class: "blobby-narrow",
            Card { title: "Something went wrong", size: CardSize::Lg,
                Alert { tone: AlertTone::Danger, title: "{status_label(status)}", body: message }
                Link { content: "Back to your stores", url: "/" }
            }
        }
    };
    render(ctx, status, "Something went wrong", body)
}

/// What kind of failure `status` is, for people rather than for HTTP.
fn status_label(status: StatusCode) -> &'static str {
    match status {
        StatusCode::NOT_FOUND => "Not found",
        StatusCode::FORBIDDEN => "Not allowed",
        StatusCode::BAD_REQUEST => "Not understood",
        StatusCode::CONFLICT => "Already taken",
        StatusCode::SERVICE_UNAVAILABLE => "Unavailable for now",
        _ => "Failed",
    }
}

fn see_other(location: &str) -> poem::ResponseBuilder {
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, location)
}

// [spec:blobby:req:web.home]
fn welcome() -> Element {
    rsx! {
        div { class: "blobby-narrow blobby-welcome",
            Card { title: "Sign in to blobby", size: CardSize::Lg,
                Text {
                    content: "blobby keeps the speech recordings Divvun's language teams collect. \
                              Sign in with the GitHub account your team knows you by.",
                }
                a {
                    class: button_class(
                        ButtonHierarchy::Primary,
                        ButtonTreatment::Solid,
                        ButtonTone::Accent,
                        ButtonSize::Md,
                    ),
                    href: "/auth/github",
                    span { class: "nd-button__label", "Sign in with GitHub" }
                }
                Divider {}
                Text {
                    kind: TextKind::Small,
                    content: "You see the stores of the GitHub teams you belong to.",
                }
            }
        }
    }
}

/// What someone may do in a store, as badges whose tone rises with the right.
// [spec:blobby:req:web.home]
fn rights(access: &StoreAccess) -> Vec<(&'static str, BadgeTone)> {
    [
        (access.read, "Read", BadgeTone::Neutral),
        (access.upload, "Upload", BadgeTone::Info),
        (access.delete, "Delete", BadgeTone::Warning),
    ]
    .into_iter()
    .filter(|(may, _, _)| *may)
    .map(|(_, right, tone)| (right, tone))
    .collect()
}

// [spec:blobby:req:web.home]
async fn home<V, M>(ctx: Context<State<V, M>>) -> Response
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let Ok(session) = caller(ctx.req()) else {
        return render(&ctx, StatusCode::OK, "Sign in", welcome());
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
    let login = &session.data.login;
    let detail = match stores.len() {
        1 => format!("Signed in as {login}, with one store"),
        count => format!("Signed in as {login}, with {count} stores"),
    };
    let rows: Vec<(String, Vec<(&str, BadgeTone)>)> = stores
        .iter()
        .map(|access| (access.store.to_string(), rights(access)))
        .collect();
    let body = rsx! {
        {title_row(VNode::empty(), "Your stores", &detail)}
        if rows.is_empty() {
            EmptyState {
                title: "No stores yet",
                body: "You may not read any store. Ask your language team to add you.",
            }
        } else {
            Table {
                    label: "Each store holds one language's recordings",
                    columns: vec![NdTrack::Fill(1), NdTrack::Auto],
                    TableRow {
                        TableHeaderCell { label: "Store" }
                        TableHeaderCell { label: "You may" }
                    }
                    for (store, rights) in rows {
                        TableRow {
                            TableCell {
                                Link { content: "{store}", url: "/stores/{store}" }
                            }
                            TableCell {
                                Stack {
                                    direction: StackDirection::Row,
                                    gap: StackGap::Xs,
                                    wrap: true,
                                    for (right, tone) in rights {
                                        Badge { label: right, tone }
                                    }
                                }
                            }
                        }
                    }
            }
        }
    };
    render(&ctx, StatusCode::OK, "Stores", body)
}

/// A size for people: bytes below a KiB, else one decimal of the largest binary unit that fits.
// [spec:blobby:req:web.browse+1]
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// The address of `store`'s listing of `folder`, from the page starting at `page`.
// [spec:blobby:req:web.browse+1]
fn listing_href(store: &StoreName, folder: Option<&str>, page: Option<&str>) -> String {
    let mut url = Url::parse("http://blobby/stores").expect("a valid base");
    {
        let mut segments = url.path_segments_mut().expect("an http URL has a path");
        segments.push(store.as_str());
        if let Some(folder) = folder {
            segments.extend(folder.split('/'));
        }
    }
    if let Some(page) = page {
        url.query_pairs_mut().append_pair("page", page);
    }
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    }
}

struct Folder {
    name: String,
    href: String,
}

struct File {
    name: String,
    href: Option<String>,
    audio: bool,
    size: String,
    bytes: u64,
    blake3: Option<String>,
}

/// The caller's session, or else a redirect that signs them in and brings them back here.
// [spec:blobby:req:web.browse+1]
// [spec:blobby:req:web.playback+1]
fn signed_in<S: Clone + Send + Sync + 'static>(ctx: &Context<S>) -> Result<Session, Response> {
    caller(ctx.req()).map_err(|_| {
        let here = ctx
            .req()
            .uri()
            .path_and_query()
            .map_or("/", |here| here.as_str());
        let return_to: String = form_urlencoded::byte_serialize(here.as_bytes()).collect();
        see_other(&format!("/auth/github?return_to={return_to}")).finish()
    })
}

/// The store the `store` path parameter names, when it is configured and `session` may read it.
// [spec:blobby:req:web.browse+1]
// [spec:blobby:req:web.playback+1]
async fn readable_store<V, M>(
    ctx: &Context<State<V, M>>,
    session: &Session,
) -> Result<StoreConfig, Response>
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let state = ctx.state();
    let Some(store) = ctx
        .param("store")
        .and_then(|name| StoreName::parse(name).ok())
        .and_then(|name| state.configured(&name))
    else {
        return Err(failure(
            ctx,
            StatusCode::NOT_FOUND,
            "There is no such store.",
        ));
    };
    match state
        .permissions
        .permissions(&session.data.login, &store.name)
        .await
    {
        Ok(access) if access.read => Ok(store.clone()),
        Ok(_) => {
            let message = format!("You may not read {}.", store.name);
            Err(failure(ctx, StatusCode::FORBIDDEN, &message))
        }
        Err(error) => {
            tracing::warn!(target: "blobby::web", error = %error, "permissions unavailable");
            Err(failure(
                ctx,
                StatusCode::SERVICE_UNAVAILABLE,
                "GitHub could not be asked which stores you may use. Try again shortly.",
            ))
        }
    }
}

/// The address that plays or opens the file at `path`.
// [spec:blobby:req:web.playback+1]
fn file_href(store: &StoreName, path: &BlobPath) -> String {
    let mut url = Url::parse("http://blobby/files").expect("a valid base");
    url.path_segments_mut()
        .expect("an http URL has a path")
        .push(store.as_str())
        .extend(path.segments());
    url.path().to_owned()
}

// [spec:blobby:req:web.browse+1]
async fn browse<V, M>(ctx: Context<State<V, M>>) -> Response
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let session = match signed_in(&ctx) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let store = match readable_store(&ctx, &session).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    let state = ctx.state().clone();
    let folder = match ctx
        .param("folder")
        .map(|folder| folder.strip_suffix('/').unwrap_or(folder))
        .filter(|folder| !folder.is_empty())
    {
        None => None,
        Some(folder) => match BlobPath::parse(folder) {
            Ok(folder) => Some(folder),
            Err(_) => {
                return failure(&ctx, StatusCode::BAD_REQUEST, "That is not a folder name.");
            }
        },
    };
    let page = ctx.query_param("page");
    let below = folder
        .as_ref()
        .map(|folder| format!("{folder}/"))
        .unwrap_or_default();
    let listed = match state.account.container_link(
        &store.container,
        Access::Read,
        Timestamp::now() + OWN_LINK_LIFETIME,
    ) {
        Ok(link) => state
            .blobs
            .list_level(link.url(), &below, page.as_deref())
            .await
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    let level = match listed {
        Ok(level) => level,
        Err(error) => {
            tracing::warn!(target: "blobby::web", %error, store = %store.name, "listing failed");
            return failure(
                &ctx,
                StatusCode::SERVICE_UNAVAILABLE,
                "The store could not be listed. Try again shortly.",
            );
        }
    };

    let name = store.name.clone();
    let mut crumbs = vec![
        ("Stores".to_owned(), "/".to_owned()),
        (name.to_string(), listing_href(&name, None, None)),
    ];
    if let Some(folder) = &folder {
        let segments: Vec<&str> = folder.segments().collect();
        for end in 1..=segments.len() {
            let path = segments[..end].join("/");
            crumbs.push((
                segments[end - 1].to_owned(),
                listing_href(&name, Some(&path), None),
            ));
        }
    }
    let folders: Vec<Folder> = level
        .prefixes
        .iter()
        .map(|prefix| {
            let path = prefix.trim_end_matches('/');
            Folder {
                name: format!("{}/", path.strip_prefix(&below).unwrap_or(path)),
                href: listing_href(&name, Some(path), None),
            }
        })
        .collect();
    let files: Vec<File> = level
        .blobs
        .iter()
        .map(|blob| {
            let path = BlobPath::parse(&blob.name).ok();
            File {
                name: blob
                    .name
                    .strip_prefix(&below)
                    .unwrap_or(&blob.name)
                    .to_owned(),
                href: path.as_ref().map(|path| file_href(&name, path)),
                audio: path
                    .as_ref()
                    .is_some_and(|path| content_type(path).starts_with("audio/")),
                size: human_size(blob.size),
                bytes: blob.size,
                blake3: blob.blake3.map(|hash| hash.to_string()),
            }
        })
        .collect();
    let more = level
        .next_marker
        .as_deref()
        .map(|marker| listing_href(&name, folder.as_ref().map(BlobPath::as_str), Some(marker)));
    let title = match &folder {
        Some(folder) => format!("{folder} in {name}"),
        None => name.to_string(),
    };
    let empty = folders.is_empty() && files.is_empty();
    if empty && page.is_none() && folder.is_some() {
        return failure(
            &ctx,
            StatusCode::NOT_FOUND,
            "Nothing is stored in that folder.",
        );
    }
    let heading = crumbs
        .last()
        .map(|(label, _)| label.clone())
        .unwrap_or_default();
    let detail = match &folder {
        Some(folder) => format!("Folder {folder} in the {name} store"),
        None => format!("The top of the {name} store"),
    };
    let paged = page.is_some() || more.is_some();
    let here = if paged { " on this page" } else { "" };
    let total = human_size(files.iter().map(|file| file.bytes).sum());
    let stats = [
        (folders.len().to_string(), format!("Folders{here}")),
        (files.len().to_string(), format!("Files{here}")),
        (total, format!("Size of the files{here}")),
    ];
    let last = crumbs.len() - 1;
    let crumbs = rsx! {
        Breadcrumb { label: "Folders",
            for (index, (label, href)) in crumbs.into_iter().enumerate() {
                if index > 0 {
                    Text { kind: TextKind::Small, content: "/" }
                }
                Link { content: "{label}", url: "{href}", current: index == last }
            }
        }
    };
    let body = rsx! {
        {title_row(crumbs, &heading, &detail)}
        if empty {
            EmptyState {
                title: "Nothing is stored here yet",
                body: "Files uploaded with `blobby upload` appear here.",
            }
        } else {
            Grid { columns: GridColumns::N3, gap: GridGap::Md,
                for (value, label) in stats {
                    Card { size: CardSize::Sm,
                        Stat {
                            value,
                            label,
                            size: StatSize::Sm,
                            tone: StatTone::Neutral,
                            align: StatAlign::Start,
                        }
                    }
                }
            }
        }
        if !folders.is_empty() {
            Table { label: "Folders", columns: vec![NdTrack::Fill(1)],
                    TableRow {
                        TableHeaderCell { label: "Name" }
                    }
                    for folder in folders {
                        TableRow {
                            TableCell {
                                Link { content: "{folder.name}", url: "{folder.href}" }
                            }
                        }
                    }
            }
        }
        if !files.is_empty() {
            Table {
                    label: "Files",
                    columns: vec![
                        NdTrack::Fill(1),
                        NdTrack::Auto,
                        NdTrack::HideBelow { min_width: 960, track: NdTrackSize::Auto },
                        NdTrack::HideBelow { min_width: 640, track: NdTrackSize::Auto },
                    ],
                    TableRow {
                        TableHeaderCell { label: "Name" }
                        TableHeaderCell { label: "Size", align: TableHeaderCellAlign::End }
                        TableHeaderCell { label: "BLAKE3" }
                        TableHeaderCell { label: "Listen" }
                    }
                    for file in files {
                        TableRow {
                            TableCell {
                                if let Some(href) = &file.href {
                                    Link { content: "{file.name}", url: "{href}" }
                                } else {
                                    Text { content: "{file.name}" }
                                }
                            }
                            TableCell { align: TableCellAlign::End,
                                span { title: "{file.bytes} bytes", "{file.size}" }
                            }
                            TableCell {
                                if let Some(hash) = file.blake3 {
                                    span { title: "{hash}",
                                        Text { kind: TextKind::Code, content: "{&hash[..16]}…" }
                                    }
                                } else {
                                    Text { kind: TextKind::Small, content: "not recorded" }
                                }
                            }
                            TableCell {
                                if let (Some(href), true) = (&file.href, file.audio) {
                                    audio {
                                        class: "blobby-player",
                                        controls: true,
                                        preload: "none",
                                        src: "{href}",
                                    }
                                }
                            }
                        }
                    }
            }
        }
        if let Some(more) = more {
            a {
                class: more_link_class(),
                href: "{more}",
                aria_current: "false",
                "data-current": "false",
                span { class: "nd-link__content", "More files" }
            }
        }
    };
    render(&ctx, StatusCode::OK, &title, body)
}

// [spec:blobby:req:web.playback+1]
// [spec:blobby:req:http.audit]
async fn play<V, M>(ctx: Context<State<V, M>>) -> Response
where
    V: TokenVerifier + BrowserLogin + 'static,
    M: MembershipSource + 'static,
{
    let session = match signed_in(&ctx) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let store = match readable_store(&ctx, &session).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    let Some(path) = ctx
        .param("path")
        .and_then(|path| BlobPath::parse(path).ok())
    else {
        return failure(&ctx, StatusCode::BAD_REQUEST, "That is not a file name.");
    };
    let state = ctx.state();
    let unavailable = |ctx: &Context<State<V, M>>| {
        failure(
            ctx,
            StatusCode::SERVICE_UNAVAILABLE,
            "The file cannot be opened right now. Try again shortly.",
        )
    };
    let link = match state.account.blob_read_link(
        &store.container,
        &path,
        Timestamp::now() + state.link_lifetime,
    ) {
        Ok(link) => link,
        Err(error) => {
            tracing::warn!(target: "blobby::web", %error, "no read link for a file");
            return unavailable(&ctx);
        }
    };
    if let Err(error) = state
        .audit
        .record(
            &session.data,
            Action::ReadLink,
            Some(&store.name),
            Some(&path),
        )
        .await
    {
        tracing::warn!(target: "blobby::web", %error, "a file read could not be audited");
        return unavailable(&ctx);
    }
    see_other(link.url().as_str())
        .header(header::CACHE_CONTROL, "no-store")
        .finish()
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
        .asset_manifest(AssetManifest::from_embedded(&assets()))
        .rsx_app_wrapper(document::<State<V, M>>)
        .get("/", home::<V, M>)
        .get("/stores/:store", browse::<V, M>)
        .get("/stores/:store/*folder", browse::<V, M>)
        .get("/files/:store/*path", play::<V, M>)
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
        for path in ["/", "/stores/sme", "/stores/sme/a/b?page=x"] {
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

    // [spec:blobby:req:web.browse+1/test]
    #[test]
    fn sizes_and_listing_addresses_read_well() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(5 * 1024 * 1024 + 1), "5.0 MiB");
        assert_eq!(human_size(u64::MAX), "16384.0 PiB");

        let sme = StoreName::parse("sme").unwrap();
        assert_eq!(listing_href(&sme, None, None), "/stores/sme");
        assert_eq!(
            listing_href(&sme, Some("čállin/take 1+2#?"), Some("m&k")),
            "/stores/sme/%C4%8D%C3%A1llin/take%201+2%23%3F?page=m%26k"
        );
    }

    // [spec:blobby:req:web.playback+1/test]
    #[test]
    fn file_addresses_encode_each_segment() {
        let sme = StoreName::parse("sme").unwrap();
        let path = BlobPath::parse("čállin/take #1?.wav").unwrap();
        assert_eq!(
            file_href(&sme, &path),
            "/files/sme/%C4%8D%C3%A1llin/take%20%231%3F.wav"
        );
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
