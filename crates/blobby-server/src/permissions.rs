use std::{
    collections::HashMap,
    future::Future,
    sync::Mutex,
    time::{Duration, Instant},
};

use blobby_core::{StoreName, api::StoreAccess};
use trapezia::github::GitHubApp;

const MEMBERSHIP_TTL: Duration = Duration::from_secs(60);

// [spec:blobby:def:access.permissions+1]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    pub read: bool,
    pub upload: bool,
    pub delete: bool,
    pub admin: bool,
}

impl Permissions {
    /// What these permissions allow in `store`, as the API reports it.
    pub fn in_store(self, store: StoreName) -> StoreAccess {
        StoreAccess {
            store,
            read: self.read,
            upload: self.upload,
            delete: self.delete,
        }
    }
}

// [spec:blobby:def:access.permissions+1]
#[derive(Debug, thiserror::Error)]
pub enum PermissionError {
    #[error("GitHub team membership could not be checked")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}

// [spec:blobby:def:access.permissions+1]
pub trait MembershipSource: Send + Sync {
    fn is_active_member(
        &self,
        org: &str,
        team: &str,
        login: &str,
    ) -> impl Future<Output = Result<bool, PermissionError>> + Send;
}

// [spec:blobby:def:access.permissions+1]
// [spec:blobby:req:access.rules+1]
impl MembershipSource for GitHubApp {
    async fn is_active_member(
        &self,
        org: &str,
        team: &str,
        login: &str,
    ) -> Result<bool, PermissionError> {
        self.team_membership(org, team, login)
            .await
            .map(|membership| membership.is_some_and(|membership| membership.is_active()))
            .map_err(|error| PermissionError::Unavailable(Box::new(error)))
    }
}

// [spec:blobby:def:access.permissions+1]
pub struct TeamPermissions<M> {
    source: M,
    org: String,
    access_team: String,
    admin_team: String,
    ttl: Duration,
    cache: Mutex<HashMap<(String, String), (bool, Instant)>>,
}

impl<M: MembershipSource> TeamPermissions<M> {
    pub fn new(source: M, org: String, access_team: String, admin_team: String) -> Self {
        Self {
            source,
            org,
            access_team,
            admin_team,
            ttl: MEMBERSHIP_TTL,
            cache: Mutex::new(HashMap::new()),
        }
    }

    // [spec:blobby:req:access.cache]
    async fn is_member(&self, team: &str, login: &str) -> Result<bool, PermissionError> {
        let key = (team.to_owned(), login.to_owned());
        let cached = self
            .cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
            .filter(|(_, asked_at)| asked_at.elapsed() < self.ttl)
            .map(|(member, _)| *member);
        if let Some(member) = cached {
            return Ok(member);
        }
        let member = self.source.is_active_member(&self.org, team, login).await?;
        self.cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(key, (member, Instant::now()));
        Ok(member)
    }

    /// What `login` may do, the same in every store.
    // [spec:blobby:req:access.rules+1]
    pub async fn permissions(&self, login: &str) -> Result<Permissions, PermissionError> {
        if self.is_member(&self.admin_team, login).await? {
            return Ok(Permissions {
                read: true,
                upload: true,
                delete: true,
                admin: true,
            });
        }
        let member = self.is_member(&self.access_team, login).await?;
        Ok(Permissions {
            read: member,
            upload: member,
            delete: false,
            admin: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };

    use super::*;

    #[derive(Clone, Default)]
    struct FakeGitHub {
        members: Arc<Mutex<HashSet<(String, String)>>>,
        asked: Arc<AtomicUsize>,
        down: Arc<AtomicBool>,
    }

    impl FakeGitHub {
        fn join(&self, team: &str, login: &str) {
            self.members
                .lock()
                .unwrap()
                .insert((team.to_owned(), login.to_owned()));
        }

        fn leave(&self, team: &str, login: &str) {
            self.members
                .lock()
                .unwrap()
                .remove(&(team.to_owned(), login.to_owned()));
        }
    }

    impl MembershipSource for FakeGitHub {
        async fn is_active_member(
            &self,
            org: &str,
            team: &str,
            login: &str,
        ) -> Result<bool, PermissionError> {
            assert_eq!(org, "giellalt");
            self.asked.fetch_add(1, Ordering::SeqCst);
            if self.down.load(Ordering::SeqCst) {
                return Err(PermissionError::Unavailable("GitHub is down".into()));
            }
            Ok(self
                .members
                .lock()
                .unwrap()
                .contains(&(team.to_owned(), login.to_owned())))
        }
    }

    fn permissions(github: &FakeGitHub) -> TeamPermissions<FakeGitHub> {
        TeamPermissions::new(
            github.clone(),
            "giellalt".to_owned(),
            "blob-access".to_owned(),
            "blob-admins".to_owned(),
        )
    }

    const ADMIN: Permissions = Permissions {
        read: true,
        upload: true,
        delete: true,
        admin: true,
    };
    const MEMBER: Permissions = Permissions {
        read: true,
        upload: true,
        delete: false,
        admin: false,
    };
    const NONE: Permissions = Permissions {
        read: false,
        upload: false,
        delete: false,
        admin: false,
    };

    // [spec:blobby:def:access.permissions+1/test]
    // [spec:blobby:req:access.rules+1/test]
    #[tokio::test]
    async fn members_read_and_upload_and_admins_do_everything() {
        let github = FakeGitHub::default();
        github.join("blob-access", "linguist");
        github.join("blob-admins", "admin");
        github.join("blob-access", "both");
        github.join("blob-admins", "both");
        let permissions = permissions(&github);

        assert_eq!(permissions.permissions("linguist").await.unwrap(), MEMBER);
        assert_eq!(permissions.permissions("admin").await.unwrap(), ADMIN);
        assert_eq!(permissions.permissions("both").await.unwrap(), ADMIN);
        assert_eq!(permissions.permissions("stranger").await.unwrap(), NONE);

        let sme = StoreName::parse("sme").unwrap();
        let access = MEMBER.in_store(sme.clone());
        assert_eq!(access.store, sme);
        assert!(access.read && access.upload && !access.delete);
    }

    // [spec:blobby:req:access.cache/test]
    #[tokio::test]
    async fn answers_are_cached_until_they_expire() {
        let github = FakeGitHub::default();
        github.join("blob-access", "linguist");
        let mut permissions = permissions(&github);

        for _ in 0..3 {
            assert_eq!(permissions.permissions("linguist").await.unwrap(), MEMBER);
        }
        assert_eq!(
            github.asked.load(Ordering::SeqCst),
            2,
            "admin team and access team once each"
        );

        github.leave("blob-access", "linguist");
        assert_eq!(permissions.permissions("linguist").await.unwrap(), MEMBER);
        permissions.ttl = Duration::ZERO;
        assert_eq!(permissions.permissions("linguist").await.unwrap(), NONE);
    }

    // [spec:blobby:req:access.cache/test]
    #[tokio::test]
    async fn unreachable_github_fails_closed_without_caching() {
        let github = FakeGitHub::default();
        github.join("blob-access", "linguist");
        let permissions = permissions(&github);

        github.down.store(true, Ordering::SeqCst);
        assert!(matches!(
            permissions.permissions("linguist").await,
            Err(PermissionError::Unavailable(_))
        ));
        github.down.store(false, Ordering::SeqCst);
        assert_eq!(permissions.permissions("linguist").await.unwrap(), MEMBER);
    }
}
