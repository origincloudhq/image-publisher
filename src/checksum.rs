//! Checksum files as the vendors write them.
//!
//! Two layouts are in use: the GNU one (`<digest> *<name>`, Ubuntu and
//! AlmaLinux) and the BSD one (`SHA256 (<name>) = <digest>`, Rocky Linux).

use std::sync::LazyLock;

use regex::Regex;

static GNU: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9a-fA-F]{64}) [ *](.+)$").expect("valid regex"));
static BSD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^SHA256 \((.+)\) = ([0-9a-fA-F]{64})$").expect("valid regex"));

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ChecksumError {
    #[error("{0} is not listed in the checksum file")]
    Missing(String),
    #[error("the checksum file lists {0} with different digests")]
    Conflict(String),
}

/// One `(file name, SHA-256 digest)` line, the digest in lower-case hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub digest: String,
}

/// Reads every SHA-256 line of a checksum file; other lines (comments, other
/// algorithms) are ignored.
pub fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_end();
            if let Some(c) = GNU.captures(line) {
                Some((c[2].to_string(), c[1].to_ascii_lowercase()))
            } else {
                BSD.captures(line)
                    .map(|c| (c[1].to_string(), c[2].to_ascii_lowercase()))
            }
        })
        .map(|(name, digest)| Entry { name, digest })
        .collect()
}

/// The digest listed for `name`. A name listed twice with different digests
/// is an error, never a guess.
pub fn digest_for(entries: &[Entry], name: &str) -> Result<String, ChecksumError> {
    let mut found: Option<&str> = None;
    for entry in entries.iter().filter(|e| e.name == name) {
        match found {
            Some(d) if d != entry.digest => return Err(ChecksumError::Conflict(name.to_string())),
            _ => found = Some(&entry.digest),
        }
    }
    found
        .map(str::to_string)
        .ok_or_else(|| ChecksumError::Missing(name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const D1: &str = "50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb";
    const D2: &str = "45f84237e13b99bb11339566434c59aa2d5d0f5b090f487202c09c0b45b8512b";

    #[test]
    fn parses_gnu_lines_with_binary_and_text_markers() {
        let text = format!("{D1} *a.img\n{D2}  b.img\n");
        let e = parse(&text);
        assert_eq!(digest_for(&e, "a.img").unwrap(), D1);
        assert_eq!(digest_for(&e, "b.img").unwrap(), D2);
    }

    #[test]
    fn parses_bsd_lines_and_skips_comments_and_other_algorithms() {
        let text = format!(
            "# a.qcow2: 649199616 bytes\nSHA256 (a.qcow2) = {}\nSHA512 (a.qcow2) = ab\n",
            D1.to_uppercase()
        );
        let e = parse(&text);
        assert_eq!(e.len(), 1);
        assert_eq!(digest_for(&e, "a.qcow2").unwrap(), D1);
    }

    #[test]
    fn a_missing_name_is_an_error() {
        let e = parse(&format!("{D1} *a.img\n"));
        assert_eq!(
            digest_for(&e, "b.img"),
            Err(ChecksumError::Missing("b.img".into()))
        );
    }

    #[test]
    fn conflicting_digests_for_one_name_are_an_error() {
        let e = parse(&format!("{D1} *a.img\n{D2} *a.img\n"));
        assert_eq!(
            digest_for(&e, "a.img"),
            Err(ChecksumError::Conflict("a.img".into()))
        );
    }

    #[test]
    fn repeating_the_same_digest_is_fine() {
        let e = parse(&format!("{D1} *a.img\n{D1} *a.img\n"));
        assert_eq!(digest_for(&e, "a.img").unwrap(), D1);
    }
}
