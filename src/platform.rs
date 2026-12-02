//! What a run needs from the platform, as the steps it takes. The client of
//! the platform's APIs implements it; tests use a fake.

use anyhow::Result;
use serde::Serialize;

use crate::catalog::Family;

/// Where a public image stands in its family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Published, never promoted.
    Unpromoted,
    /// The image the family launches.
    Current,
    /// Replaced or withdrawn; it is never promoted again by a run.
    Retired,
}

#[derive(Debug, Clone)]
pub struct PublicImage {
    pub name: String,
    /// SHA-256 of the file the image was published from, lower-case hex.
    pub source_sha256: String,
    pub state: State,
}

/// A verified vendor build.
#[derive(Debug, Clone)]
pub struct Build {
    pub url: String,
    pub sha256: String,
    /// `YYYY-MM-DD`, when the source says.
    pub date: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

pub trait Platform {
    /// The family's public images.
    fn images(&self, family: &Family) -> Result<Vec<PublicImage>>;
    /// Publishes `build` from its URL, verified against its digest, without
    /// making it current. Returns the new image's name.
    fn publish(&self, family: &Family, build: &Build) -> Result<String>;
    /// Launches the image by name; one entry per check.
    fn probe(&self, family: &Family, image: &str) -> Result<Vec<ProbeCheck>>;
    /// Makes the image current, deprecating the one it replaces.
    fn promote(&self, family: &Family, image: &str) -> Result<()>;
}
