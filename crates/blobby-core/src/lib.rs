//! Names, manifests, and API types shared by the blobby server and CLI.

pub mod api;
pub mod names;

pub use names::{BlobPath, NameError, StoreName};
