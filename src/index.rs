//! Reading a vendor's directory index: build identifiers and links.

use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

static HREF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"href="([^"?#]+)""#).expect("valid regex"));
static RELEASE_DIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^release-(?P<date>\d{8})(?:\.(?P<rev>\d+))?/$").expect("valid regex")
});

/// A vendor build: its date and, for several builds on one day, a revision.
/// Orders chronologically.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BuildId {
    pub date: NaiveDate,
    pub rev: u32,
}

impl BuildId {
    pub fn from_parts(date: &str, rev: Option<&str>) -> Option<Self> {
        Some(Self {
            date: NaiveDate::parse_from_str(date, "%Y%m%d").ok()?,
            rev: rev.map_or(Some(0), |r| r.parse().ok())?,
        })
    }
}

/// The relative links of an index page, in page order, without duplicates.
/// Absolute links and links to parent or sort-order views are not entries.
pub fn links(html: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in HREF.captures_iter(html) {
        let href = &c[1];
        if href.starts_with('/') || href.contains("://") || href.starts_with("..") {
            continue;
        }
        if !out.iter().any(|l| l == href) {
            out.push(href.to_string());
        }
    }
    out
}

/// The `release-<date>[.<rev>]/` directories of an Ubuntu index, with their
/// link text, oldest first. The daily `current/` builds do not match.
pub fn release_dirs(html: &str) -> Vec<(BuildId, String)> {
    let mut dirs: Vec<(BuildId, String)> = links(html)
        .into_iter()
        .filter_map(|link| {
            let c = RELEASE_DIR.captures(&link)?;
            let id = BuildId::from_parts(&c["date"], c.name("rev").map(|m| m.as_str()))?;
            Some((id, link))
        })
        .collect();
    dirs.sort();
    dirs
}

/// The files of an index whose names match `pattern`, with their build ids,
/// oldest first. `pattern` needs a `date` group (`YYYYMMDD`) and may have a
/// `rev` group. A moving name such as `...-latest.x86_64.qcow2` has no date
/// and never matches.
pub fn dated_files(html: &str, pattern: &Regex) -> Vec<(BuildId, String)> {
    let mut files: Vec<(BuildId, String)> = links(html)
        .into_iter()
        .filter_map(|link| {
            let c = pattern.captures(&link)?;
            let id = BuildId::from_parts(&c["date"], c.name("rev").map(|m| m.as_str()))?;
            Some((id, link))
        })
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
        <a href="?C=N;O=D">Name</a> <a href="/releases/">Parent</a>
        <a href="release-20260926/">release-20260926/</a>
        <a href="release-20261017/">x</a><a href="release-20261017/">x</a>
        <a href="release-20261017.1/">x</a>
        <a href="current/">current/</a>
        <a href="release-2026/">bad</a>"#;

    #[test]
    fn release_dirs_are_ordered_and_skip_current() {
        let dirs = release_dirs(PAGE);
        let names: Vec<_> = dirs.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "release-20260926/",
                "release-20261017/",
                "release-20261017.1/"
            ]
        );
    }

    #[test]
    fn dated_files_skip_moving_names() {
        let re = Regex::new(
            r"^Rocky-9-GenericCloud-Base-\d+\.\d+-(?P<date>\d{8})\.(?P<rev>\d+)\.x86_64\.qcow2$",
        )
        .unwrap();
        let html = r#"<a href="Rocky-9-GenericCloud-Base.latest.x86_64.qcow2">l</a>
            <a href="Rocky-9-GenericCloud-Base-9.8-20261001.0.x86_64.qcow2">a</a>
            <a href="Rocky-9-GenericCloud-Base-9.9-20261112.1.x86_64.qcow2">b</a>
            <a href="Rocky-9-GenericCloud-Base-9.9-20261112.0.x86_64.qcow2">c</a>"#;
        let files = dated_files(html, &re);
        assert_eq!(files.len(), 3);
        assert_eq!(
            files.last().unwrap().1,
            "Rocky-9-GenericCloud-Base-9.9-20261112.1.x86_64.qcow2"
        );
    }
}
