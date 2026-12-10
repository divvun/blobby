use std::{
    collections::HashMap,
    future::Future,
    sync::Mutex,
    time::{Duration, Instant},
};

use blobby_core::{StoreName, api::StoreAccess};
use trapezia::github::GitHubApp;

use crate::config::StoreConfig;

const MEMBERSHIP_TTL: Duration = Duration::from_secs(60);

// [spec:blobby:def:access.permissions]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    pub read: bool,
    pub upload: bool,
    pub delete: bool,
}

// [spec:blobby:def:access.permissions]
#[derive(Debug, thiserror::Error)]
pub enum PermissionError {
    #[error("GitHub team membership could not be checked")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}

// [spec:blobby:def:access.permissions]
pub trait MembershipSource: Send + Sync {
    fn is_active_member(
        &self,
        org: &str,
        team: &str,
        login: &str,
    ) -> impl Future<Output = Result<bool, PermissionError>> + Send;
}

// [spec:blobby:def:access.permissions]
// [spec:blobby:req:access.rules]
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

// [spec:blobby:def:access.permissions]
pub struct TeamPermissions<M> {
    source: M,
    org: String,
    admin_team: String,
    stores: Vec<StoreConfig>,
    ttl: Duration,
    cache: Mutex<HashMap<(String, String), (bool, Instant)>>,
}

impl<M: MembershipSource> TeamPermissions<M> {
    pub fn new(source: M, org: String, admin_team: String, stores: Vec<StoreConfig>) -> Self {
        Self {
            source,
            org,
            admin_team,
            stores,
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

    // [spec:blobby:req:access.rules]
    pub async fn permissions(
        &self,
        login: &str,
        store: &StoreName,
    ) -> Result<Permissions, PermissionError> {
        let Some(config) = self.stores.iter().find(|config| &config.name == store) else {
            return Ok(Permissions::default());
        };
        if self.is_member(&self.admin_team, login).await? {
            return Ok(Permissions {
                read: true,
                upload: true,
                delete: true,
            });
        }
        let member = self.is_member(&config.team, login).await?;
        Ok(Permissions {
            read: member,
            upload: member,
            delete: false,
        })
    }

    /// Every configured store `login` may read, with what they may do there.
    // [spec:blobby:req:access.rules]
    pub async fn stores(&self, login: &str) -> Result<Vec<StoreAccess>, PermissionError> {
        let mut stores = Vec::new();
        for config in &self.stores {
            let permissions = self.permissions(login, &config.name).await?;
            if permissions.read {
                stores.push(StoreAccess {
                    store: config.name.clone(),
                    read: permissions.read,
                    upload: permissions.upload,
                    delete: permissions.delete,
                });
            }
        }
        Ok(stores)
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

    use blobby_azure::ContainerName;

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

    fn store(name: &str) -> StoreConfig {
        StoreConfig {
            name: StoreName::parse(name).unwrap(),
            container: ContainerName::parse(&format!("speech-{name}")).unwrap(),
            team: format!("speech-{name}"),
        }
    }

    fn permissions(github: &FakeGitHub) -> TeamPermissions<FakeGitHub> {
        TeamPermissions::new(
            github.clone(),
            "giellalt".to_owned(),
            "speech-admins".to_owned(),
            vec![store("sme"), store("smj")],
        )
    }

    fn name(store: &str) -> StoreName {
        StoreName::parse(store).unwrap()
    }

    const ALL: Permissions = Permissions {
        read: true,
        upload: true,
        delete: true,
    };
    const MEMBER: Permissions = Permissions {
        read: true,
        upload: true,
        delete: false,
    };
    const NONE: Permissions = Permissions {
        read: false,
        upload: false,
        delete: false,
    };

    // [spec:blobby:def:access.permissions/test]
    // [spec:blobby:req:access.rules/test]
    #[tokio::test]
    async fn teams_grant_their_store_and_admins_grant_everything() {
        let github = FakeGitHub::default();
        github.join("speech-sme", "linguist");
        github.join("speech-admins", "admin");
        let permissions = permissions(&github);

        assert_eq!(
            permissions
                .permissions("linguist", &name("sme"))
                .await
                .unwrap(),
            MEMBER
        );
        assert_eq!(
            permissions
                .permissions("linguist", &name("smj"))
                .await
                .unwrap(),
            NONE
        );
        assert_eq!(
            permissions
                .permissions("admin", &name("smj"))
                .await
                .unwrap(),
            ALL
        );
        assert_eq!(
            permissions
                .permissions("stranger", &name("sme"))
                .await
                .unwrap(),
            NONE
        );
        assert_eq!(
            permissions
                .permissions("admin", &name("sma"))
                .await
                .unwrap(),
            NONE
        );

        let stores = permissions.stores("linguist").await.unwrap();
        assert_eq!(stores.len(), 1);
        assert_eq!(stores[0].store, name("sme"));
        assert!(stores[0].upload && !stores[0].delete);
        assert_eq!(permissions.stores("admin").await.unwrap().len(), 2);
        assert!(permissions.stores("stranger").await.unwrap().is_empty());
    }

    // [spec:blobby:req:access.cache/test]
    #[tokio::test]
    async fn answers_are_cached_until_they_expire() {
        let github = FakeGitHub::default();
        github.join("speech-sme", "linguist");
        let mut permissions = permissions(&github);

        for _ in 0..3 {
            assert_eq!(
                permissions
                    .permissions("linguist", &name("sme"))
                    .await
                    .unwrap(),
                MEMBER
            );
        }
        assert_eq!(
            github.asked.load(Ordering::SeqCst),
            2,
            "admin team and store team once each"
        );

        github.leave("speech-sme", "linguist");
        assert_eq!(
            permissions
                .permissions("linguist", &name("sme"))
                .await
                .unwrap(),
            MEMBER
        );
        permissions.ttl = Duration::ZERO;
        assert_eq!(
            permissions
                .permissions("linguist", &name("sme"))
                .await
                .unwrap(),
            NONE
        );
    }

    // [spec:blobby:req:access.cache/test]
    #[tokio::test]
    async fn unreachable_github_fails_closed_without_caching() {
        let github = FakeGitHub::default();
        github.join("speech-sme", "linguist");
        let permissions = permissions(&github);

        github.down.store(true, Ordering::SeqCst);
        assert!(matches!(
            permissions.permissions("linguist", &name("sme")).await,
            Err(PermissionError::Unavailable(_))
        ));
        github.down.store(false, Ordering::SeqCst);
        assert_eq!(
            permissions
                .permissions("linguist", &name("sme"))
                .await
                .unwrap(),
            MEMBER
        );
    }
}
