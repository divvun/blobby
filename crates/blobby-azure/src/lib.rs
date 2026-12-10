//! Signed container links and blob calls for blobby's Azure stores.

mod sas;

pub use sas::{Access, Account, AzureError, ContainerName, StoreLink};
