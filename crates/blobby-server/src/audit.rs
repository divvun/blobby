use blobby_core::{BlobPath, StoreName};
use pgorm::{Connection as _, DatabasePool};

use crate::login::SessionData;

// [spec:blobby:req:http.audit+1]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Login,
    ReadLink,
    UploadLink,
    Delete,
    CreateStore,
    RemoveStore,
}

impl Action {
    // [spec:blobby:req:http.audit+1]
    fn as_str(self) -> &'static str {
        match self {
            Action::Login => "login",
            Action::ReadLink => "read_link",
            Action::UploadLink => "upload_link",
            Action::Delete => "delete",
            Action::CreateStore => "create_store",
            Action::RemoveStore => "remove_store",
        }
    }
}

/// The audit record in PostgreSQL, written before any link, session, or deletion is handed out.
// [spec:blobby:def:http+1]
#[derive(Clone)]
pub struct Audit {
    pool: DatabasePool,
}

impl Audit {
    pub fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    // [spec:blobby:req:http.audit+1]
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

#[cfg(test)]
mod tests {
    use super::*;

    // [spec:blobby:req:http.audit+1/test]
    #[test]
    fn every_action_is_one_the_schema_accepts() {
        let schema = include_str!("../resources/schema.sql");
        let check = schema
            .lines()
            .find(|line| line.trim_start().starts_with("action TEXT NOT NULL CHECK"))
            .expect("the audit table checks its actions");
        let allowed: Vec<&str> = check.split('\'').skip(1).step_by(2).collect();
        let actions = [
            Action::Login,
            Action::ReadLink,
            Action::UploadLink,
            Action::Delete,
            Action::CreateStore,
            Action::RemoveStore,
        ];
        assert_eq!(
            actions.map(Action::as_str).to_vec(),
            allowed,
            "the code and the schema name the same actions"
        );
    }
}
