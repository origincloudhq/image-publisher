//! The digests last published per family (`check --published <file>`).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};

/// Family slug to the SHA-256 last published for it.
#[derive(Debug, Default, Clone)]
pub struct Published(BTreeMap<String, String>);

impl Published {
    /// Reads a JSON or YAML map of slug to digest. A `sha256:` prefix is
    /// accepted, and digests are compared case-insensitively.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid published file {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let raw: BTreeMap<String, String> = serde_yaml_ng::from_str(text)?;
        let mut map = BTreeMap::new();
        for (slug, digest) in raw {
            let digest = digest
                .trim()
                .trim_start_matches("sha256:")
                .to_ascii_lowercase();
            if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("the digest for {slug} is not a SHA-256 digest");
            }
            map.insert(slug, digest);
        }
        Ok(Self(map))
    }

    pub fn digest(&self, slug: &str) -> Option<&str> {
        self.0.get(slug).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb";

    #[test]
    fn reads_json_and_prefixed_digests() {
        let p = Published::parse(&format!(r#"{{"a": "sha256:{}"}}"#, D.to_uppercase())).unwrap();
        assert_eq!(p.digest("a"), Some(D));
        assert_eq!(p.digest("b"), None);
    }

    #[test]
    fn rejects_a_malformed_digest() {
        assert!(Published::parse(r#"{"a": "abc"}"#).is_err());
    }
}
