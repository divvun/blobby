use blobby_core::{BlobPath, StoreName};
use pgorm::{Connection as _, DatabasePool};

use crate::login::SessionData;

// [spec:blobby:req:http.audit]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Login,
    ReadLink,
    UploadLink,
    Delete,
}

impl Action {
    // [spec:blobby:req:http.audit]
    fn as_str(self) -> &'static str {
        match self {
            Action::Login => "login",
            Action::ReadLink => "read_link",
            Action::UploadLink => "upload_link",
            Action::Delete => "delete",
        }
    }
}

/// The audit record in PostgreSQL, written before any link, session, or deletion is handed out.
// [spec:blobby:def:http]
#[derive(Clone)]
pub struct Audit {
    pool: DatabasePool,
}

impl Audit {
    pub fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    // [spec:blobby:req:http.audit]
    pub async fn record(
        &self,
        who: &SessionData,
        action: Action,
        store: Option<&StoreName>,
        path: Option<&BlobPath>,
    ) -> Result<(), pgorm::Error> {
        let conn = self.pool.get().await?;
        conn.execute(
            "INSERT INTO audit_events(user_id, github_login, action, store, path) VALUES ($1, $2, $3, $4, $5)",
            &[
                &*who.user_id,
                &who.login,
                &action.as_str(),
                &store.map(StoreName::as_str),
                &path.map(BlobPath::as_str),
            ],
        )
        .await?;
        tracing::info!(
            target: "blobby::audit",
            action = action.as_str(),
            login = %who.login,
            store = store.map(StoreName::as_str),
            path = path.map(BlobPath::as_str),
        );
        Ok(())
    }
}
