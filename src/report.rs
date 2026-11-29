//! The JSON `check` prints.

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Report {
    pub families: Vec<FamilyReport>,
}

impl Report {
    /// True when every family's newest build is verified.
    pub fn all_verified(&self) -> bool {
        self.families
            .iter()
            .all(|f| f.verification.status == Status::Verified)
    }
}

#[derive(Debug, Serialize)]
pub struct FamilyReport {
    pub family: String,
    /// The dated, unchanging URL of the newest build. Absent when the build
    /// could not be determined.
    pub url: Option<String>,
    /// SHA-256 of the image at `url`. Withheld when verification failed.
    pub sha256: Option<String>,
    /// The build's date (`YYYY-MM-DD`), when the source says.
    pub build_date: Option<String>,
    pub verification: Verification,
    /// With `--published`: the digest last published for the family.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_sha256: Option<String>,
    /// With `--published`: a verified build other than the published one is
    /// waiting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_build_waiting: Option<bool>,
    /// Ubuntu only: why this build was made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<Release>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The checksum file's signature checks against the pinned key (or the
    /// digest is pinned in the catalog) and the digest comes from it.
    Verified,
    /// The source offers nothing to check; its digest is not to be trusted.
    Unverified,
    /// The check ran and failed: changed content, a forged signature, an
    /// unreadable file.
    Failed,
}

#[derive(Debug, Serialize)]
pub struct Verification {
    pub status: Status,
    pub reason: String,
}

impl Verification {
    pub fn verified(reason: impl Into<String>) -> Self {
        Self {
            status: Status::Verified,
            reason: reason.into(),
        }
    }
    pub fn unverified(reason: impl Into<String>) -> Self {
        Self {
            status: Status::Unverified,
            reason: reason.into(),
        }
    }
    pub fn failed(reason: impl Into<String>) -> Self {
        Self {
            status: Status::Failed,
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Release {
    /// The previous build, the one this build's manifest is compared with.
    pub previous_build: String,
    pub days_since_previous: i64,
    /// Packages added, removed or at another version since the previous build.
    pub changed_packages: usize,
    pub reason: ReleaseReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseReason {
    /// Built inside the weekly window with new packages: Ubuntu only does
    /// that for a security update.
    Security,
    /// Built on the weekly schedule, a week or more after the previous one.
    Scheduled,
    /// The manifests could not be compared, or show no change.
    Unknown,
}
