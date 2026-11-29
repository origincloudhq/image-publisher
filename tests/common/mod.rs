//! Replays recorded vendor responses, so tests never touch the network.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use image_publisher::catalog::Catalog;
use image_publisher::fetch::{Fetch, FetchError};

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The shipped catalog.
pub fn catalog() -> Catalog {
    Catalog::load(&root().join("catalog.yaml")).expect("the shipped catalog loads")
}

/// Serves `tests/fixtures/<host>/<path>` for `https://<host>/<path>` (a
/// directory URL is `index.html`), with per-URL overrides: `Some` replaces the
/// body, `None` answers 404.
#[derive(Default)]
pub struct Fixtures {
    overrides: HashMap<String, Option<Vec<u8>>>,
}

impl Fixtures {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn replace(mut self, url: &str, body: impl Into<Vec<u8>>) -> Self {
        self.overrides.insert(url.to_string(), Some(body.into()));
        self
    }

    pub fn remove(mut self, url: &str) -> Self {
        self.overrides.insert(url.to_string(), None);
        self
    }

    /// The recorded body of `url`.
    pub fn recorded(url: &str) -> Vec<u8> {
        let mut path = url.trim_start_matches("https://").to_string();
        if path.ends_with('/') {
            path.push_str("index.html");
        }
        std::fs::read(root().join("tests/fixtures").join(path))
            .unwrap_or_else(|e| panic!("no recorded response for {url}: {e}"))
    }
}

impl Fetch for Fixtures {
    fn get(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        match self.overrides.get(url) {
            Some(Some(body)) => return Ok(body.clone()),
            Some(None) => return Err(FetchError::NotFound(url.to_string())),
            None => {}
        }
        let mut path = url.trim_start_matches("https://").to_string();
        if path.ends_with('/') {
            path.push_str("index.html");
        }
        std::fs::read(root().join("tests/fixtures").join(&path))
            .map_err(|_| FetchError::NotFound(url.to_string()))
    }
}

pub fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}
