//! Why Ubuntu made a build: its package manifest against the previous build's.
//!
//! Ubuntu publishes a new cloud image only for a security update, and
//! otherwise at most once a week. A build less than a week after the previous
//! one that changed packages is therefore a security build; one a week or more
//! later is the weekly build. The manifests do not mark security updates, so
//! this is inferred from that cadence.

use std::collections::BTreeMap;

use crate::index::BuildId;
use crate::report::{Release, ReleaseReason};

/// The builds more than this many days apart are on the weekly schedule.
const WEEKLY_DAYS: i64 = 7;

/// Package name to version, from a manifest (`<package>\t<version>` lines).
pub fn parse_manifest(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.to_string(), fields.next()?.to_string()))
        })
        .collect()
}

/// Packages added, removed or at another version.
pub fn changed_packages(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> usize {
    let changed_or_added = new.iter().filter(|(k, v)| old.get(*k) != Some(*v)).count();
    let removed = old.keys().filter(|k| !new.contains_key(*k)).count();
    changed_or_added + removed
}

pub fn release(
    previous: &BuildId,
    previous_label: &str,
    current: &BuildId,
    comparison: Option<usize>,
) -> Release {
    let days = (current.date - previous.date).num_days();
    let reason = match comparison {
        None | Some(0) => ReleaseReason::Unknown,
        Some(_) if days < WEEKLY_DAYS => ReleaseReason::Security,
        Some(_) => ReleaseReason::Scheduled,
    };
    Release {
        previous_build: previous_label.trim_end_matches('/').to_string(),
        days_since_previous: days,
        changed_packages: comparison.unwrap_or(0),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> BuildId {
        BuildId::from_parts(s, None).unwrap()
    }

    #[test]
    fn counts_added_removed_and_changed() {
        let old = parse_manifest("a\t1\nb\t1\nc\t1\n");
        let new = parse_manifest("a\t1\nb\t2\nd\t1\n");
        // b changed, d added, c removed
        assert_eq!(changed_packages(&old, &new), 3);
    }

    #[test]
    fn a_short_gap_with_changes_is_a_security_build() {
        let r = release(
            &id("20261106"),
            "release-20261106/",
            &id("20261109"),
            Some(5),
        );
        assert_eq!(r.reason, ReleaseReason::Security);
        assert_eq!(r.days_since_previous, 3);
    }

    #[test]
    fn a_week_or_more_is_the_scheduled_build() {
        let r = release(
            &id("20260926"),
            "release-20260926/",
            &id("20261017"),
            Some(80),
        );
        assert_eq!(r.reason, ReleaseReason::Scheduled);
        let r = release(
            &id("20261010"),
            "release-20261010/",
            &id("20261017"),
            Some(2),
        );
        assert_eq!(r.reason, ReleaseReason::Scheduled);
    }

    #[test]
    fn no_comparison_or_no_change_is_unknown() {
        assert_eq!(
            release(&id("20261106"), "p", &id("20261109"), None).reason,
            ReleaseReason::Unknown
        );
        assert_eq!(
            release(&id("20261106"), "p", &id("20261109"), Some(0)).reason,
            ReleaseReason::Unknown
        );
    }
}
