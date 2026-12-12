//! The stores: the storage account's containers whose names are store names.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use blobby_azure::{Account, BlobError, Blobs, ContainerName};
use blobby_core::StoreName;

const LISTING_TTL: Duration = Duration::from_secs(60);

/// A store, and the container it lives in, which has the store's name.
// [spec:blobby:def:stores]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    pub name: StoreName,
    pub container: ContainerName,
}

impl Store {
    // [spec:blobby:syn:names.store+1]
    pub fn new(name: StoreName) -> Self {
        let container =
            ContainerName::parse(name.as_str()).expect("every store name is a container name");
        Self { name, container }
    }
}

// [spec:blobby:def:stores]
#[derive(Debug, thiserror::Error)]
#[error("the storage account's containers could not be listed")]
pub struct StoresUnavailable(#[source] pub BlobError);

/// The stores among the containers `names`, in name order. A container whose name is not a
/// store name, such as `$logs`, is not a store.
// [spec:blobby:def:stores]
fn stores_among(names: &[String]) -> Vec<Store> {
    let mut stores: Vec<Store> = names
        .iter()
        .filter_map(|name| StoreName::parse(name).ok())
        .map(Store::new)
        .collect();
    stores.sort_by(|a, b| a.name.cmp(&b.name));
    stores
}

/// The stores, listed through a container-listing link and remembered for a minute.
// [spec:blobby:def:stores]
pub struct Stores {
    blobs: Blobs,
    ttl: Duration,
    listing: Mutex<Option<(Vec<Store>, Instant)>>,
}

impl Default for Stores {
    fn default() -> Self {
        Self {
            blobs: Blobs::default(),
            ttl: LISTING_TTL,
            listing: Mutex::new(None),
        }
    }
}

impl Stores {
    /// Every store in `account`, in name order.
    // [spec:blobby:def:stores]
    // [spec:blobby:req:stores.listing]
    pub async fn list(&self, account: &Account) -> Result<Vec<Store>, StoresUnavailable> {
        if let Some(stores) = self.remembered() {
            return Ok(stores);
        }
        let names = self
            .blobs
            .containers(&account.container_listing_link())
            .await
            .map_err(StoresUnavailable)?;
        let stores = stores_among(&names);
        *self.lock() = Some((stores.clone(), Instant::now()));
        Ok(stores)
    }

    /// The store named `name`, if its container exists.
    // [spec:blobby:req:stores.listing]
    pub async fn find(
        &self,
        account: &Account,
        name: &StoreName,
    ) -> Result<Option<Store>, StoresUnavailable> {
        Ok(self
            .list(account)
            .await?
            .into_iter()
            .find(|store| &store.name == name))
    }

    /// Drops the listing, so the next request lists the account again.
    // [spec:blobby:req:stores.listing]
    pub fn forget(&self) {
        *self.lock() = None;
    }

    fn remembered(&self) -> Option<Vec<Store>> {
        self.lock()
            .as_ref()
            .filter(|(_, listed_at)| listed_at.elapsed() < self.ttl)
            .map(|(stores, _)| stores.clone())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<(Vec<Store>, Instant)>> {
        self.listing
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> Store {
        Store::new(StoreName::parse(name).unwrap())
    }

    // [spec:blobby:def:stores/test]
    #[test]
    fn only_containers_named_like_stores_are_stores() {
        let names: Vec<String> = ["smj", "$logs", "9to5", "sme", "Sme", "ab", "sma-x", "sm--a"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            stores_among(&names),
            vec![store("sma-x"), store("sme"), store("smj")]
        );
        assert!(stores_among(&[]).is_empty());
    }

    // [spec:blobby:def:stores/test]
    #[test]
    fn stores_live_in_containers_of_their_name() {
        for name in ["sme", "sma-x", "abcdefghijklmnopqrstuvwxyz012345"] {
            let store = store(name);
            assert_eq!(store.name.as_str(), name);
            assert_eq!(store.container.as_str(), name);
        }
    }

    // [spec:blobby:req:stores.listing/test]
    #[test]
    fn listings_are_reused_until_stale_or_forgotten() {
        let stores = Stores::default();
        assert_eq!(stores.remembered(), None);
        *stores.lock() = Some((vec![store("sme")], Instant::now()));
        assert_eq!(stores.remembered(), Some(vec![store("sme")]));
        stores.forget();
        assert_eq!(stores.remembered(), None);

        let stale = Stores {
            ttl: Duration::ZERO,
            ..Stores::default()
        };
        *stale.lock() = Some((vec![store("sme")], Instant::now()));
        assert_eq!(stale.remembered(), None, "a listing older than the limit");
    }
}
