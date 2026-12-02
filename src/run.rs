//! `run`: publish, probe and promote each family's new verified build, then
//! delete its obsolete ones.
//!
//! No state is kept between runs: what is already published is read from the
//! platform. A published build that was never promoted (its probe failed, or a
//! run stopped half way) is probed again rather than published twice, so its
//! alert stays up for as long as the probe fails.

use chrono::NaiveDate;
use serde::Serialize;

use crate::catalog::Catalog;
use crate::cleanup::{self, Cleanup};
use crate::platform::{Build, Platform, ProbeCheck, State};
use crate::report::{FamilyReport, ReleaseReason, Report, Status};

/// Days a new build may stay unpublished before it alerts.
const STALE_DAYS: i64 = 7;
/// The same for a build made for a security fix (48 hours).
const STALE_SECURITY_DAYS: i64 = 2;

#[derive(Debug, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    /// The newest build is already current, or was retired.
    NothingNew,
    Promoted {
        image: String,
    },
    /// The build is not the vendor's, or that could not be checked.
    NotVerified {
        reason: String,
    },
    ProbeFailed {
        image: String,
        failed: Vec<ProbeCheck>,
    },
    /// A platform call failed.
    Error {
        message: String,
    },
}

#[derive(Debug, Serialize)]
pub struct FamilyRun {
    pub family: String,
    pub url: Option<String>,
    #[serde(flatten)]
    pub outcome: Outcome,
    /// Set when the newest build has been waiting too long: its age in days.
    pub stale_days: Option<i64>,
    /// What became of obsolete builds; `None` for a family not in the catalog.
    pub cleanup: Option<Cleanup>,
}

#[derive(Debug, Serialize)]
pub struct RunReport {
    pub families: Vec<FamilyRun>,
}

impl RunReport {
    /// One line per thing to alert on; empty when all is well.
    pub fn problems(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for f in &self.families {
            let build = f.url.as_deref().unwrap_or("unknown build");
            match &f.outcome {
                Outcome::NothingNew | Outcome::Promoted { .. } => {}
                Outcome::NotVerified { reason } => {
                    lines.push(format!("{}: not verified: {build}: {reason}", f.family));
                }
                Outcome::ProbeFailed { image, failed } => {
                    for c in failed {
                        lines.push(format!(
                            "{}: probe failed: {image} ({build}): {}: {}",
                            f.family, c.name, c.detail
                        ));
                    }
                }
                Outcome::Error { message } => {
                    lines.push(format!("{}: {build}: {message}", f.family));
                }
            }
            if let Some(days) = f.stale_days {
                lines.push(format!(
                    "{}: unpublished for {days} days: {build}",
                    f.family
                ));
            }
            for error in f.cleanup.iter().flat_map(|c| &c.errors) {
                lines.push(format!("{}: cleanup: {error}", f.family));
            }
        }
        lines
    }
}

/// Acts on what `check` found. One family failing never stops the others.
pub fn run(
    platform: &dyn Platform,
    catalog: &Catalog,
    checked: &Report,
    today: NaiveDate,
) -> RunReport {
    let families = checked
        .families
        .iter()
        .map(|found| {
            let outcome = run_family(platform, catalog, found);
            let current = matches!(outcome, Outcome::NothingNew | Outcome::Promoted { .. });
            FamilyRun {
                family: found.family.clone(),
                url: found.url.clone(),
                stale_days: (!current).then(|| stale_days(found, today)).flatten(),
                outcome,
                // After publishing, and whatever came of it.
                cleanup: catalog
                    .family(&found.family)
                    .map(|family| cleanup::run(platform, family)),
            }
        })
        .collect();
    RunReport { families }
}

fn run_family(platform: &dyn Platform, catalog: &Catalog, found: &FamilyReport) -> Outcome {
    if found.verification.status != Status::Verified {
        return Outcome::NotVerified {
            reason: found.verification.reason.clone(),
        };
    }
    let (Some(family), Some(url), Some(sha256)) =
        (catalog.family(&found.family), &found.url, &found.sha256)
    else {
        return Outcome::Error {
            message: "the verified build has no family, URL or digest".into(),
        };
    };
    let build = Build {
        url: url.clone(),
        sha256: sha256.clone(),
        date: found.build_date.clone(),
    };

    let result = (|| -> anyhow::Result<Outcome> {
        let images = platform.images(family)?;
        let mut same = images
            .iter()
            .filter(|i| i.source_sha256.eq_ignore_ascii_case(&build.sha256));
        let image = if same.clone().any(|i| i.state != State::Unpromoted) {
            return Ok(Outcome::NothingNew);
        } else if let Some(unpromoted) = same.next() {
            unpromoted.name.clone()
        } else {
            platform.publish(family, &build)?
        };

        let checks = platform.probe(family, &image)?;
        // A probe that checked nothing proves nothing.
        anyhow::ensure!(!checks.is_empty(), "the probe of {image} reported no check");
        let failed: Vec<_> = checks.into_iter().filter(|c| !c.passed).collect();
        if !failed.is_empty() {
            return Ok(Outcome::ProbeFailed { image, failed });
        }
        platform.promote(family, &image)?;
        Ok(Outcome::Promoted { image })
    })();
    result.unwrap_or_else(|e| Outcome::Error {
        message: format!("{e:#}"),
    })
}

/// The build's age, when it is past what its kind allows. A build that failed
/// verification reports no digest but is still dated.
fn stale_days(found: &FamilyReport, today: NaiveDate) -> Option<i64> {
    let date: NaiveDate = found.build_date.as_deref()?.parse().ok()?;
    let security = found
        .release
        .as_ref()
        .is_some_and(|r| r.reason == ReleaseReason::Security);
    let limit = if security {
        STALE_SECURITY_DAYS
    } else {
        STALE_DAYS
    };
    let age = (today - date).num_days();
    (age >= limit).then_some(age)
}
