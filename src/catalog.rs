//! The catalog: one entry per public image family.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;

use crate::signature::normalize_fingerprint;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogFile {
    /// Anchors for the YAML, such as the vendor keys the families share.
    #[serde(default, rename = "x-keys")]
    _keys: Option<serde::de::IgnoredAny>,
    families: Vec<Family>,
}

/// A loaded catalog and the directory its key files are relative to.
#[derive(Debug, Clone)]
pub struct Catalog {
    pub families: Vec<Family>,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Family {
    /// The stable family name, such as `ubuntu-24-04`.
    pub slug: String,
    /// The account instances log in as. Only an entry with a
    /// `config_schema_version` may leave it out: its image may have none.
    #[serde(default)]
    pub default_user: Option<String>,
    pub boot_volume_gib: u32,
    /// The version of the family's configuration schema its images implement,
    /// for a family that has one. The platform refuses to register an image
    /// of such a family without it, and of any other family with it.
    #[serde(default)]
    pub config_schema_version: Option<u32>,
    pub source: Source,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    /// A vendor's published cloud image, trusted only after its signature
    /// checks against the vendor's pinned key.
    Vendor(VendorSource),
    /// An artifact of our own build pipeline, trusted by its pinned digest.
    Build(BuildSource),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VendorSource {
    pub layout: Layout,
    /// The directory index to read builds from: the directory's URL, ending in
    /// `/`, or its `index.html` where the server does not answer the directory.
    pub index_url: String,
    /// `release_dirs`: the image's file name in every build directory.
    /// `dated_files`: a regular expression for the dated file names, with a
    /// `date` group (`YYYYMMDD`) and optionally a `rev` group.
    pub image: String,
    /// The checksum file. `{image}` stands for the build's file name.
    pub checksum_file: String,
    /// The package manifest next to the image (`release_dirs` only); it is
    /// compared with the previous build's to tell why a build was made.
    #[serde(default)]
    pub manifest: Option<String>,
    /// Absent when the vendor signs nothing: the family is then reported as
    /// unverified.
    #[serde(default)]
    pub signature: Option<Signature>,
}

impl VendorSource {
    /// The directory the index's links are relative to, ending in `/`.
    pub fn base_url(&self) -> &str {
        self.index_url
            .strip_suffix("index.html")
            .unwrap_or(&self.index_url)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// `<index>/release-<date>[.<rev>]/<image>` with the checksum file inside
    /// the build directory (Ubuntu).
    ReleaseDirs,
    /// Dated image files next to a moving `latest` name (AlmaLinux, Rocky).
    DatedFiles,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Signature {
    /// A separate signature file for the checksum file.
    Detached {
        /// `{image}` stands for the build's file name.
        file: String,
        key: KeyPin,
    },
    /// The checksum file itself is clear-signed.
    Inline { key: KeyPin },
}

impl Signature {
    pub fn key(&self) -> &KeyPin {
        match self {
            Signature::Detached { key, .. } | Signature::Inline { key } => key,
        }
    }
}

/// A vendor key committed to the repository and the fingerprint it must have.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyPin {
    /// Path of the armored key, relative to the catalog file.
    pub file: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSource {
    pub url: String,
    /// SHA-256 of the artifact, lower-case hex.
    pub sha256: String,
}

/// Names that move from one build to the next. A URL naming one is not a
/// stable reference to a single build.
pub fn is_moving_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("latest") || lower.contains("current")
}

impl Catalog {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read catalog {}", path.display()))?;
        let dir = path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Self::parse(&text, dir).with_context(|| format!("invalid catalog {}", path.display()))
    }

    pub fn parse(text: &str, dir: PathBuf) -> Result<Self> {
        let file: CatalogFile = serde_yaml_ng::from_str(text)?;
        let catalog = Self {
            families: file.families,
            dir,
        };
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn family(&self, slug: &str) -> Option<&Family> {
        self.families.iter().find(|f| f.slug == slug)
    }

    fn validate(&self) -> Result<()> {
        let slug = Regex::new(r"^[a-z0-9]+(-[a-z0-9]+)*$")?;
        let mut seen = HashSet::new();
        for f in &self.families {
            if !slug.is_match(&f.slug) {
                bail!(
                    "family slug {:?} is not lower-case words joined by '-'",
                    f.slug
                );
            }
            if !seen.insert(&f.slug) {
                bail!("family {} appears twice", f.slug);
            }
            match &f.default_user {
                Some(user) if user.trim().is_empty() => {
                    bail!("{}: default_user is empty", f.slug);
                }
                None if f.config_schema_version.is_none() => {
                    bail!("{}: default_user is missing", f.slug);
                }
                _ => {}
            }
            if f.config_schema_version == Some(0) {
                bail!("{}: config_schema_version must be at least 1", f.slug);
            }
            if f.boot_volume_gib == 0 {
                bail!("{}: boot_volume_gib must be at least 1", f.slug);
            }
            f.source.validate().with_context(|| f.slug.clone())?;
        }
        Ok(())
    }
}

impl Source {
    fn validate(&self) -> Result<()> {
        match self {
            Source::Build(b) => {
                if is_moving_url(&b.url) {
                    bail!("build url {} names a moving build", b.url);
                }
                if b.sha256.len() != 64 || !b.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                    bail!("build sha256 is not a SHA-256 digest");
                }
            }
            Source::Vendor(v) => {
                if !v.base_url().ends_with('/') {
                    bail!("index_url must end in '/' or '/index.html'");
                }
                if v.layout == Layout::DatedFiles {
                    let re = Regex::new(&v.image).context("image is not a valid pattern")?;
                    if !re.capture_names().flatten().any(|n| n == "date") {
                        bail!("image pattern needs a (?P<date>...) group");
                    }
                }
                if v.manifest.is_some() && v.layout != Layout::ReleaseDirs {
                    bail!("manifest is only supported by the release_dirs layout");
                }
                if let Some(sig) = &v.signature {
                    let fpr = normalize_fingerprint(&sig.key().fingerprint);
                    if fpr.len() != 40 || !fpr.chars().all(|c| c.is_ascii_hexdigit()) {
                        bail!("key fingerprint must be 40 hex digits");
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Catalog> {
        Catalog::parse(text, PathBuf::from("."))
    }

    const FAMILY: &str = "
families:
  - slug: a-1
    default_user: u
    boot_volume_gib: 4
    source:
      kind: build
      url: https://example.com/a/20260101/a.img
      sha256: 50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb
";

    #[test]
    fn a_build_source_loads() {
        let c = parse(FAMILY).unwrap();
        assert!(matches!(c.family("a-1").unwrap().source, Source::Build(_)));
    }

    #[test]
    fn a_moving_build_url_is_rejected() {
        let err = parse(&FAMILY.replace("20260101", "latest")).unwrap_err();
        assert!(format!("{err:#}").contains("moving"), "{err:#}");
    }

    #[test]
    fn duplicate_slugs_are_rejected() {
        let twice = format!("{FAMILY}{}", FAMILY.replace("families:\n", ""));
        assert!(parse(&twice).is_err());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(
            parse(&FAMILY.replace("boot_volume_gib: 4", "boot_volume_gib: 4\n    size: 1"))
                .is_err()
        );
    }

    #[test]
    fn a_config_schema_version_is_optional_and_from_1() {
        let with = |value: &str| {
            parse(&FAMILY.replace(
                "boot_volume_gib: 4",
                &format!("boot_volume_gib: 4\n    config_schema_version: {value}"),
            ))
        };
        let none = parse(FAMILY).unwrap();
        assert_eq!(none.families[0].config_schema_version, None);
        let one = with("1").unwrap();
        assert_eq!(one.families[0].config_schema_version, Some(1));
        for value in ["0", "-1", "1.5", "one", "'1'"] {
            assert!(with(value).is_err(), "{value}");
        }
    }

    #[test]
    fn only_a_family_with_a_config_schema_may_leave_out_default_user() {
        let without = FAMILY.replace("    default_user: u\n", "");
        let err = parse(&without).unwrap_err();
        assert!(format!("{err:#}").contains("default_user"), "{err:#}");
        let schema = without.replace(
            "boot_volume_gib: 4",
            "boot_volume_gib: 4\n    config_schema_version: 1",
        );
        assert_eq!(parse(&schema).unwrap().families[0].default_user, None);
        let empty = FAMILY.replace("default_user: u", "default_user: ''");
        assert!(parse(&empty).is_err());
    }

    #[test]
    fn an_index_url_is_a_directory_or_its_index_html() {
        let vendor = |url: &str| {
            parse(&format!(
                "
families:
  - slug: a-1
    default_user: u
    boot_volume_gib: 4
    source:
      kind: vendor
      layout: release_dirs
      index_url: {url}
      image: a.img
      checksum_file: SHA256SUMS
"
            ))
        };
        for url in ["https://example.com/a/", "https://example.com/a/index.html"] {
            let c = vendor(url).unwrap();
            let Source::Vendor(v) = &c.families[0].source else {
                panic!("not a vendor source")
            };
            assert_eq!(v.base_url(), "https://example.com/a/");
        }
        for url in ["https://example.com/a", "https://example.com/a-index.html"] {
            assert!(vendor(url).is_err(), "{url}");
        }
    }

    #[test]
    fn a_short_fingerprint_is_rejected() {
        let text = "
families:
  - slug: a-1
    default_user: u
    boot_volume_gib: 4
    source:
      kind: vendor
      layout: dated_files
      index_url: https://example.com/
      image: '^a-(?P<date>\\d{8})\\.img$'
      checksum_file: CHECKSUM
      signature:
        kind: inline
        key: {file: k.asc, fingerprint: ABCD}
";
        assert!(format!("{:#}", parse(text).unwrap_err()).contains("40 hex"));
    }
}
