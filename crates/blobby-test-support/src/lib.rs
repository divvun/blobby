//! Stand-ins for GitHub, and connections to the PostgreSQL and Azurite that
//! `scripts/test_docker.sh` starts, shared by the server's and the CLI's integration tests.

pub mod server;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use blobby_azure::{Account, ContainerName};
use blobby_core::StoreName;
use blobby_server::{
    login::{BrowserLogin, LoginError, TokenVerifier},
    permissions::{MembershipSource, PermissionError},
};
use jiff::Timestamp;
use trapezia::github::{GitHubUser, GitHubUserId, LoginBinding};
use url::Url;

pub const AZURITE_ACCOUNT: &str = "devstoreaccount1";
pub const AZURITE_KEY: &str =
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

/// A started browser login: the binding it is for, and its context.
type Flow = (LoginBinding, Option<String>);

/// Vouches only for tokens and codes a test issued; `github-is-down` stands for GitHub failing.
#[derive(Clone, Default)]
pub struct FakeVerifier {
    tokens: Arc<Mutex<HashMap<String, GitHubUser>>>,
    flows: Arc<Mutex<HashMap<String, Flow>>>,
    authorize: Option<Url>,
}

impl FakeVerifier {
    /// Sends browsers to `authorize`, with the login's `state` added, instead of to `github.test`.
    pub fn authorizing_at(mut self, authorize: Url) -> Self {
        self.authorize = Some(authorize);
        self
    }

    pub fn issue(&self, token: &str, user: &GitHubUser) {
        self.tokens
            .lock()
            .unwrap()
            .insert(token.to_owned(), user.clone());
    }
}

/// Like GitHub, answers an authorize address carrying a fresh `state`, and finishes a login only
/// once, for the browser that started it, with a code a test issued.
impl BrowserLogin for FakeVerifier {
    async fn start(
        &self,
        binding: &LoginBinding,
        context: Option<String>,
    ) -> Result<Url, LoginError> {
        let state = uuid::Uuid::new_v4().to_string();
        self.flows
            .lock()
            .unwrap()
            .insert(state.clone(), (*binding, context));
        let mut authorize = self.authorize.clone().unwrap_or_else(|| {
            Url::parse("https://github.test/login/oauth/authorize").expect("a valid URL")
        });
        authorize.query_pairs_mut().append_pair("state", &state);
        Ok(authorize)
    }

    async fn finish(
        &self,
        state: &str,
        code: &str,
        binding: &LoginBinding,
    ) -> Result<(GitHubUser, Option<String>), LoginError> {
        let mut flows = self.flows.lock().unwrap();
        if flows.get(state).is_none_or(|(bound, _)| bound != binding) {
            return Err(LoginError::InvalidToken);
        }
        let (_, context) = flows.remove(state).unwrap();
        let user = self.tokens.lock().unwrap().get(code).cloned();
        user.map(|user| (user, context))
            .ok_or(LoginError::InvalidToken)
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
pub struct FakeTeams {
    members: Arc<Mutex<HashSet<(String, String)>>>,
}

impl FakeTeams {
    pub fn join(&self, team: &str, login: &str) {
        self.members
            .lock()
            .unwrap()
            .insert((team.to_owned(), login.to_owned()));
    }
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

/// A GitHub account no other test uses.
pub fn github_user() -> GitHubUser {
    let id = uuid::Uuid::new_v4();
    let number = i64::from_be_bytes(id.as_bytes()[..8].try_into().unwrap()) & i64::MAX;
    GitHubUser {
        id: GitHubUserId::new(number.max(1)).unwrap(),
        login: format!("user-{}", &id.simple().to_string()[..12]),
        name: None,
    }
}

pub fn database_url() -> String {
    std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set")
}

pub fn pool() -> pgorm::DatabasePool {
    pgorm::connect(database_url().parse::<pgorm::Config>().unwrap())
}

pub fn azurite(key: &str) -> Account {
    let endpoint = std::env::var("AZURITE_BLOB_URL").expect("AZURITE_BLOB_URL must be set");
    Account::new(AZURITE_ACCOUNT, key, Some(Url::parse(&endpoint).unwrap())).unwrap()
}

/// A store name no other test uses: `prefix`, a hyphen, and a few letters and digits.
pub fn store_name(prefix: &str) -> StoreName {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut unique = Timestamp::now().as_nanosecond().unsigned_abs() * 1000
        + u128::from(NEXT.fetch_add(1, Ordering::Relaxed) % 1000);
    let mut digits = Vec::new();
    while unique > 0 {
        digits.push(char::from_digit((unique % 36) as u32, 36).expect("below 36"));
        unique /= 36;
    }
    StoreName::parse(&format!(
        "{prefix}-{}",
        digits.iter().rev().collect::<String>()
    ))
    .unwrap()
}

/// A container name no other test uses.
pub fn container(prefix: &str) -> ContainerName {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    ContainerName::parse(&format!(
        "{prefix}-{}-{}",
        Timestamp::now().as_nanosecond(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .unwrap()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn binding(text: &str) -> LoginBinding {
        LoginBinding::new(text.as_bytes()).unwrap()
    }

    fn state_of(authorize: &Url) -> String {
        authorize
            .query_pairs()
            .find(|(key, _)| key == "state")
            .unwrap()
            .1
            .into_owned()
    }

    #[tokio::test]
    async fn the_verifier_vouches_only_for_issued_tokens() {
        let verifier = FakeVerifier::default();
        let user = github_user();
        verifier.issue("token", &user);
        assert_eq!(verifier.verify("token").await.unwrap(), user);
        assert!(matches!(
            verifier.verify("forged").await,
            Err(LoginError::InvalidToken)
        ));
        assert!(matches!(
            verifier.verify("github-is-down").await,
            Err(LoginError::Unavailable(_))
        ));
    }

    #[tokio::test]
    async fn browser_logins_finish_once_for_their_binding() {
        let verifier = FakeVerifier::default();
        let user = github_user();
        verifier.issue("code", &user);
        let mine = binding("a binding of at least sixteen bytes");
        let authorize = verifier
            .start(&mine, Some("/stores/sme".to_owned()))
            .await
            .unwrap();
        assert!(authorize.as_str().starts_with("https://github.test/"));
        let state = state_of(&authorize);

        let theirs = binding("another browser's binding value");
        assert!(matches!(
            verifier.finish(&state, "code", &theirs).await,
            Err(LoginError::InvalidToken)
        ));
        let (signed_in, context) = verifier.finish(&state, "code", &mine).await.unwrap();
        assert_eq!(signed_in, user);
        assert_eq!(context.as_deref(), Some("/stores/sme"));
        assert!(matches!(
            verifier.finish(&state, "code", &mine).await,
            Err(LoginError::InvalidToken)
        ));

        let state = state_of(&verifier.start(&mine, None).await.unwrap());
        assert!(matches!(
            verifier.finish(&state, "never-issued", &mine).await,
            Err(LoginError::InvalidToken)
        ));

        let local = Url::parse("http://localhost:8080/dev/github/login/oauth/authorize").unwrap();
        let verifier = verifier.authorizing_at(local);
        let authorize = verifier.start(&mine, None).await.unwrap();
        assert!(
            authorize
                .as_str()
                .starts_with("http://localhost:8080/dev/github/login/oauth/authorize?state=")
        );
        let state = state_of(&authorize);
        assert_eq!(
            verifier.finish(&state, "code", &mine).await.unwrap().0,
            user
        );
    }

    #[tokio::test]
    async fn teams_hold_only_who_joined_them() {
        let teams = FakeTeams::default();
        teams.join("speech-sme", "octocat");
        for (team, login, member) in [
            ("speech-sme", "octocat", true),
            ("speech-smj", "octocat", false),
            ("speech-sme", "hubot", false),
        ] {
            let found = teams.is_active_member("giellalt", team, login).await;
            assert_eq!(found.unwrap(), member, "{team} {login}");
        }
    }

    #[test]
    fn generated_names_never_repeat() {
        let users: Vec<GitHubUser> = (0..100).map(|_| github_user()).collect();
        let logins: HashSet<&str> = users.iter().map(|user| user.login.as_str()).collect();
        let ids: HashSet<i64> = users.iter().map(|user| user.id.get()).collect();
        assert_eq!((logins.len(), ids.len()), (100, 100));
        assert!(users.iter().all(|user| user.login.starts_with("user-")));

        let containers: HashSet<String> = (0..100)
            .map(|_| container("names").as_str().to_owned())
            .collect();
        assert_eq!(containers.len(), 100);

        let stores: HashSet<StoreName> = (0..2000).map(|_| store_name("sme")).collect();
        assert_eq!(stores.len(), 2000);
        assert!(
            stores
                .iter()
                .all(|store| store.as_str().starts_with("sme-"))
        );
    }
}
