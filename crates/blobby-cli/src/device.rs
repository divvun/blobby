use std::{
    ops::RangeInclusive,
    time::{Duration, Instant},
};

use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;
use url::Url;

const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const EXPIRES_IN_SECONDS: RangeInclusive<u64> = 1..=3600;
const INTERVAL_SECONDS: RangeInclusive<u64> = 1..=300;
const DEFAULT_INTERVAL_SECONDS: u64 = 5;
const SLOW_DOWN_SECONDS: u64 = 5;

// [spec:blobby:req:cli.login.device]
#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("the code expired before it was entered; run `blobby login` again")]
    Expired,
    #[error("the sign-in was declined on GitHub")]
    Denied,
    #[error("GitHub refused the sign-in: {0}")]
    Refused(String),
    #[error("GitHub sent a reply blobby does not accept")]
    Malformed,
    #[error("could not reach GitHub: {0}")]
    Http(#[source] reqwest::Error),
}

impl From<reqwest::Error> for DeviceError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.without_url())
    }
}

/// A code the person enters at `verification_uri` to let blobby act as them.
// [spec:blobby:req:cli.login.device]
pub struct DeviceCode {
    device_code: SecretString,
    pub user_code: String,
    pub verification_uri: Url,
    expires_at: Instant,
    interval: Duration,
}

#[derive(Deserialize)]
struct CodeReply {
    device_code: String,
    user_code: String,
    verification_uri: Url,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    interval: Option<u64>,
}

/// GitHub's device flow, through which a terminal obtains a GitHub token for blobby's GitHub App.
// [spec:blobby:req:cli.login.device]
pub struct DeviceFlow {
    http: reqwest::Client,
    github: Url,
    client_id: String,
}

impl DeviceFlow {
    pub fn new(http: reqwest::Client, github: Url, client_id: String) -> Self {
        Self {
            http,
            github,
            client_id,
        }
    }

    fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = self.github.clone();
        url.set_query(None);
        url.path_segments_mut()
            .expect("GitHub's URL has a path")
            .pop_if_empty()
            .extend(segments);
        url
    }

    // [spec:blobby:req:cli.login.device]
    pub async fn start(&self) -> Result<DeviceCode, DeviceError> {
        let reply: CodeReply = self
            .http
            .post(self.endpoint(&["login", "device", "code"]))
            .header("accept", "application/json")
            .form(&[("client_id", self.client_id.as_str())])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
            .map_err(|_| DeviceError::Malformed)?;
        let interval = reply.interval.unwrap_or(DEFAULT_INTERVAL_SECONDS);
        if reply.device_code.is_empty()
            || reply.user_code.is_empty()
            || !EXPIRES_IN_SECONDS.contains(&reply.expires_in)
            || !INTERVAL_SECONDS.contains(&interval)
        {
            return Err(DeviceError::Malformed);
        }
        Ok(DeviceCode {
            device_code: SecretString::from(reply.device_code),
            user_code: reply.user_code,
            verification_uri: reply.verification_uri,
            expires_at: Instant::now() + Duration::from_secs(reply.expires_in),
            interval: Duration::from_secs(interval),
        })
    }

    /// Polls until the person has entered `code`, answering the GitHub token it granted.
    // [spec:blobby:req:cli.login.device]
    pub async fn wait(&self, code: &DeviceCode) -> Result<SecretString, DeviceError> {
        let url = self.endpoint(&["login", "oauth", "access_token"]);
        let mut interval = code.interval;
        loop {
            tokio::time::sleep(interval).await;
            if Instant::now() >= code.expires_at {
                return Err(DeviceError::Expired);
            }
            let reply: TokenReply = self
                .http
                .post(url.clone())
                .header("accept", "application/json")
                .form(&[
                    ("client_id", self.client_id.as_str()),
                    ("device_code", code.device_code.expose_secret()),
                    ("grant_type", GRANT_TYPE),
                ])
                .send()
                .await?
                .json()
                .await
                .map_err(|_| DeviceError::Malformed)?;
            if let Some(token) = reply.access_token.filter(|token| !token.is_empty()) {
                return Ok(SecretString::from(token));
            }
            match reply.error.as_deref() {
                Some("authorization_pending") => {}
                Some("slow_down") => {
                    interval = match reply.interval {
                        Some(seconds) => Duration::from_secs(
                            seconds.clamp(*INTERVAL_SECONDS.start(), *INTERVAL_SECONDS.end()),
                        ),
                        None => interval + Duration::from_secs(SLOW_DOWN_SECONDS),
                    };
                }
                Some("expired_token") => return Err(DeviceError::Expired),
                Some("access_denied") => return Err(DeviceError::Denied),
                Some(error) => {
                    return Err(DeviceError::Refused(
                        reply.error_description.unwrap_or_else(|| error.to_owned()),
                    ));
                }
                None => return Err(DeviceError::Malformed),
            }
        }
    }
}
