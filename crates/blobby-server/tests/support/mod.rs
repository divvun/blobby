//! Stand-ins for GitHub, and connections to the PostgreSQL and Azurite that
//! `scripts/test_docker.sh` starts.
#![allow(dead_code)]

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use blobby_azure::{Account, ContainerName};
use blobby_server::{
    login::{LoginError, TokenVerifier},
    permissions::{MembershipSource, PermissionError},
};
use jiff::Timestamp;
use trapezia::github::{GitHubUser, GitHubUserId};
use url::Url;

pub const AZURITE_ACCOUNT: &str = "devstoreaccount1";
pub const AZURITE_KEY: &str =
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

/// Vouches only for tokens a test issued; `github-is-down` stands for GitHub failing.
#[derive(Clone, Default)]
pub struct FakeVerifier {
    tokens: Arc<Mutex<HashMap<String, GitHubUser>>>,
}

impl FakeVerifier {
    pub fn issue(&self, token: &str, user: &GitHubUser) {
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
