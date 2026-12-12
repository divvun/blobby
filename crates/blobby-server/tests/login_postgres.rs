use blobby_test_support as support;

use std::sync::Arc;

use blobby_server::{
    login::{Login, LoginError, Sessions},
    permissions::TeamPermissions,
};
use pgorm::Connection as _;
use support::{FakeTeams, FakeVerifier, github_user};
use trapezia::{
    github::GitHubUser,
    session::SessionBackend as _,
    user::{NewUser, PgUsers, UserStore as _},
    username::ascii::AsciiUsername,
    web::session::SessionToken,
};

struct Harness {
    verifier: FakeVerifier,
    teams: FakeTeams,
    login: Login<FakeVerifier, FakeTeams>,
    sessions: Arc<Sessions>,
    users: PgUsers<AsciiUsername>,
    pool: pgorm::DatabasePool,
}

fn harness() -> Harness {
    let pool = support::pool();
    let verifier = FakeVerifier::default();
    let teams = FakeTeams::default();
    let permissions = Arc::new(TeamPermissions::new(
        teams.clone(),
        "giellalt".to_owned(),
        "blob-access".to_owned(),
        "blob-admins".to_owned(),
    ));
    let sessions = Arc::new(Sessions::new(pool.clone(), "sessions"));
    Harness {
        login: Login::new(
            verifier.clone(),
            permissions,
            pool.clone(),
            sessions.clone(),
        ),
        verifier,
        teams,
        sessions,
        users: PgUsers::new(pool.clone(), "users"),
        pool,
    }
}

impl Harness {
    fn member(&self, user: &GitHubUser) {
        self.teams.join("blob-access", &user.login);
    }

    async fn users_named(&self, login: &str) -> i64 {
        let conn = self.pool.get().await.unwrap();
        conn.query_one("SELECT count(*) FROM users WHERE username = $1", &[&login])
            .await
            .unwrap()
            .try_get(0)
            .unwrap()
    }
}

// [spec:blobby:def:login+1/test]
// [spec:blobby:req:login.exchange+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn members_get_sessions_linked_to_github_ids() {
    let h = harness();
    let mut user = github_user();
    h.member(&user);
    h.verifier.issue("first-token", &user);

    let response = h.login.exchange("first-token").await.unwrap();
    assert_eq!(response.login, user.login);
    let session_id = SessionToken::parse(&response.token).expect("a session token");
    let session = h.sessions.session(session_id, None).await.unwrap();
    assert_eq!(session.data.login, user.login);
    assert_eq!(session.data.github_user_id, user.id);
    let days = (response.expires_at - jiff::Timestamp::now()).as_secs() / 86_400;
    assert!((29..=30).contains(&days));
    assert_eq!(h.users_named(&user.login).await, 1);

    let first_user = session.data.user_id;
    let old_login = user.login.clone();
    user.login = format!("{old_login}-renamed");
    h.member(&user);
    h.verifier.issue("second-token", &user);
    let renamed = h.login.exchange("second-token").await.unwrap();
    let session = h
        .sessions
        .session(SessionToken::parse(&renamed.token).unwrap(), None)
        .await
        .unwrap();
    assert_eq!(
        session.data.user_id, first_user,
        "the link follows the GitHub id"
    );
    assert_eq!(session.data.login, user.login);
}

// [spec:blobby:req:login.exchange+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn outsiders_and_bad_tokens_get_nothing() {
    let h = harness();
    let outsider = github_user();
    h.verifier.issue("outsider-token", &outsider);

    assert!(matches!(
        h.login.exchange("outsider-token").await,
        Err(LoginError::NoAccess)
    ));
    assert_eq!(
        h.users_named(&outsider.login).await,
        0,
        "no user for outsiders"
    );
    assert!(matches!(
        h.login.exchange("never-issued").await,
        Err(LoginError::InvalidToken)
    ));
    assert!(matches!(
        h.login.exchange("github-is-down").await,
        Err(LoginError::Unavailable(_))
    ));
}

// [spec:blobby:req:login.exchange+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn a_login_owned_by_another_user_is_refused() {
    let h = harness();
    let user = github_user();
    h.users
        .create_user(NewUser::new(&user.login).unwrap())
        .await
        .unwrap();
    h.member(&user);
    h.verifier.issue("squatted-token", &user);

    assert!(matches!(
        h.login.exchange("squatted-token").await,
        Err(LoginError::UsernameTaken)
    ));
}

// [spec:blobby:req:login.logout/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn logging_out_ends_the_session() {
    let h = harness();
    let user = github_user();
    h.member(&user);
    h.verifier.issue("logout-token", &user);
    let response = h.login.exchange("logout-token").await.unwrap();
    let session_id = SessionToken::parse(&response.token).unwrap();

    h.login.logout(session_id).await.unwrap();
    assert!(h.sessions.session(session_id, None).await.is_err());
}

// [spec:blobby:req:login.exchange+1/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn admins_sign_in_before_there_is_any_store() {
    let h = harness();
    let admin = github_user();
    h.teams.join("blob-admins", &admin.login);
    h.verifier.issue("admin-token", &admin);
    let response = h.login.exchange("admin-token").await.unwrap();
    assert_eq!(response.login, admin.login);
}
