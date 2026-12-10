use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use blobby_azure::ContainerName;
use blobby_core::StoreName;
use blobby_server::{
    config::StoreConfig,
    login::{Login, LoginError, Sessions, TokenVerifier},
    permissions::{MembershipSource, PermissionError, TeamPermissions},
};
use pgorm::Connection as _;
use trapezia::{
    github::{GitHubUser, GitHubUserId},
    session::SessionBackend as _,
    user::{NewUser, PgUsers, UserStore as _},
    username::ascii::AsciiUsername,
    web::session::SessionToken,
};

#[derive(Clone, Default)]
struct FakeVerifier {
    tokens: Arc<Mutex<HashMap<String, GitHubUser>>>,
}

impl FakeVerifier {
    fn issue(&self, token: &str, user: &GitHubUser) {
        self.tokens
            .lock()
            .unwrap()
            .insert(token.to_owned(), user.clone());
    }
}

impl TokenVerifier for FakeVerifier {
    async fn verify(&self, token: &str) -> Result<GitHubUser, LoginError> {
        if token == "github-is-down" {
            return Err(LoginError::Unavailable("GitHub is down".into()));
        }
        self.tokens
            .lock()
            .unwrap()
            .get(token)
            .cloned()
            .ok_or(LoginError::InvalidToken)
    }
}

#[derive(Clone, Default)]
struct FakeTeams {
    members: Arc<Mutex<HashSet<(String, String)>>>,
}

impl MembershipSource for FakeTeams {
    async fn is_active_member(
        &self,
        _org: &str,
        team: &str,
        login: &str,
    ) -> Result<bool, PermissionError> {
        Ok(self
            .members
            .lock()
            .unwrap()
            .contains(&(team.to_owned(), login.to_owned())))
    }
}

struct Harness {
    verifier: FakeVerifier,
    teams: FakeTeams,
    login: Login<FakeVerifier, FakeTeams>,
    sessions: Arc<Sessions>,
    users: PgUsers<AsciiUsername>,
    pool: pgorm::DatabasePool,
}

fn harness() -> Harness {
    let database_url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let pool = pgorm::connect(database_url.parse::<pgorm::Config>().unwrap());
    let verifier = FakeVerifier::default();
    let teams = FakeTeams::default();
    let permissions = Arc::new(TeamPermissions::new(
        teams.clone(),
        "giellalt".to_owned(),
        "speech-admins".to_owned(),
        vec![StoreConfig {
            name: StoreName::parse("sme").unwrap(),
            container: ContainerName::parse("speech-sme").unwrap(),
            team: "speech-sme".to_owned(),
        }],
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

/// A GitHub account no other test uses.
fn github_user() -> GitHubUser {
    let id = uuid::Uuid::new_v4();
    let number = i64::from_be_bytes(id.as_bytes()[..8].try_into().unwrap()) & i64::MAX;
    GitHubUser {
        id: GitHubUserId::new(number.max(1)).unwrap(),
        login: format!("user-{}", &id.simple().to_string()[..12]),
        name: None,
    }
}

impl Harness {
    fn member(&self, user: &GitHubUser) {
        self.teams
            .members
            .lock()
            .unwrap()
            .insert(("speech-sme".to_owned(), user.login.clone()));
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

// [spec:blobby:def:login/test]
// [spec:blobby:req:login.exchange/test]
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

// [spec:blobby:req:login.exchange/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn outsiders_and_bad_tokens_get_nothing() {
    let h = harness();
    let outsider = github_user();
    h.verifier.issue("outsider-token", &outsider);

    assert!(matches!(
        h.login.exchange("outsider-token").await,
        Err(LoginError::NoStores)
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

// [spec:blobby:req:login.exchange/test]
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
