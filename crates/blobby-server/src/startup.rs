use pgorm::{DatabasePool, ManagerConfig, SslMode};

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error("the database URL is not valid")]
    DatabaseUrl,
    #[error("could not set up the database connection: {0}")]
    Database(String),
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
