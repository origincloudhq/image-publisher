//! HTTP access, behind a trait so tests replay recorded vendor responses.

use std::io::Read;
use std::time::Duration;

use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("{0} was not found (HTTP 404)")]
    NotFound(String),
    #[error("cannot fetch {url}: {message}")]
    Failed { url: String, message: String },
}

pub trait Fetch {
    /// The body at `url`.
    fn get(&self, url: &str) -> Result<Vec<u8>, FetchError>;

    /// SHA-256 of the body at `url`, lower-case hex. Overridden where the body
    /// can be streamed instead of held in memory.
    fn sha256(&self, url: &str) -> Result<String, FetchError> {
        Ok(hex::encode(Sha256::digest(self.get(url)?)))
    }
}

pub struct HttpFetch {
    agent: ureq::Agent,
}

/// Largest index, checksum or manifest file read into memory.
const MAX_BODY: u64 = 64 * 1024 * 1024;

impl HttpFetch {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_body(Some(Duration::from_secs(600)))
            .user_agent(concat!("image-publisher/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent();
        Self { agent }
    }

    fn call(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>, FetchError> {
        self.agent.get(url).call().map_err(|e| match e {
            ureq::Error::StatusCode(404) => FetchError::NotFound(url.to_string()),
            other => FetchError::Failed {
                url: url.to_string(),
                message: other.to_string(),
            },
        })
    }
}

impl Default for HttpFetch {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        self.call(url)?
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| FetchError::Failed {
                url: url.to_string(),
                message: e.to_string(),
            })
    }

    fn sha256(&self, url: &str) -> Result<String, FetchError> {
        let mut response = self.call(url)?;
        let mut reader = response.body_mut().as_reader();
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = reader.read(&mut buf).map_err(|e| FetchError::Failed {
                url: url.to_string(),
                message: e.to_string(),
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    }
}
