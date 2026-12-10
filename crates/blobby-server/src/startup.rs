use blobby_azure::Account;
use pgorm::{DatabasePool, ManagerConfig, SslMode};
use reqwest::StatusCode;

use crate::config::StoreConfig;

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error("the database URL is not valid")]
    DatabaseUrl,
    #[error("could not set up the database connection: {0}")]
    Database(String),
    #[error("could not create container {container}: storage answered {status}")]
    Container { container: String, status: u16 },
    #[error("could not reach storage to create container {container}")]
    Storage {
        container: String,
        #[source]
        source: reqwest::Error,
    },
}

// [spec:blobby:req:startup.database]
pub fn connect_database(url: &str) -> Result<DatabasePool, StartupError> {
    let mut config: pgorm::Config = url.parse().map_err(|_| StartupError::DatabaseUrl)?;
    match config.get_ssl_mode() {
        SslMode::Disable => return Ok(pgorm::connect(config)),
        // `prefer` would carry on in plaintext when the server, or someone in the way, declines TLS.
        SslMode::Prefer => {
            config.ssl_mode(SslMode::Require);
        }
        _ => {}
    }
    let tls = trapezia::postgres::pqc_tls_connector(None)
        .map_err(|error| StartupError::Database(error.to_string()))?;
    pgorm::connect_with(config, tls, ManagerConfig::default(), |builder| builder)
        .map_err(|error| StartupError::Database(error.to_string()))
}

/// Creates each store's container that does not exist yet. Azure answers 409 for one that does.
// [spec:blobby:req:startup.containers]
pub async fn ensure_containers(
    account: &Account,
    stores: &[StoreConfig],
) -> Result<(), StartupError> {
    let http = reqwest::Client::new();
    for store in stores {
        let response = http
            .put(account.container_creation_link(&store.container))
            .header("x-ms-version", "2021-08-06")
            .header("content-length", "0")
            .send()
            .await
            .map_err(|source| StartupError::Storage {
                container: store.container.to_string(),
                source: source.without_url(),
            })?;
        match response.status() {
            StatusCode::CREATED => {
                tracing::info!(container = %store.container, "created the store's container");
            }
            StatusCode::CONFLICT => {}
            status => {
                return Err(StartupError::Container {
                    container: store.container.to_string(),
                    status: status.as_u16(),
                });
            }
        }
    }
    Ok(())
}
