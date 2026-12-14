//! `check`: the newest build of each family and whether it is the vendor's.

use std::path::Path;

use regex::Regex;

use crate::catalog::{
    BuildSource, Catalog, Family, KeyPin, Layout, Signature, Source, VendorSource, is_moving_url,
};
use crate::checksum::{self, Entry};
use crate::fetch::{Fetch, FetchError};
use crate::index::{self, BuildId};
use crate::published::Published;
use crate::report::{FamilyReport, Release, Report, Status, Verification};
use crate::signature::PinnedKey;
use crate::ubuntu;

#[derive(Default)]
pub struct Options<'a> {
    /// The digests last published; adds `new_build_waiting` to the report.
    pub published: Option<&'a Published>,
    /// Also download each image and hash it, to prove the URL serves the
    /// reported digest. Transfers gigabytes.
    pub verify_download: bool,
}

/// Checks `families` (all of the catalog when empty), one report each. A
/// family that cannot be checked is reported as failed; the others go on.
pub fn run(fetch: &dyn Fetch, catalog: &Catalog, slugs: &[String], options: &Options) -> Report {
    let families = catalog
        .families
        .iter()
        .filter(|f| slugs.is_empty() || slugs.contains(&f.slug))
        .map(|f| check_family(fetch, &catalog.dir, f, options))
        .collect();
    Report { families }
}

pub fn check_family(
    fetch: &dyn Fetch,
    catalog_dir: &Path,
    family: &Family,
    options: &Options,
) -> FamilyReport {
    let mut found = match &family.source {
        Source::Vendor(v) => check_vendor(fetch, catalog_dir, v),
        Source::Build(b) => check_build(b),
    };

    if options.verify_download {
        confirm_download(fetch, &mut found);
    }

    let published_sha256 = options
        .published
        .and_then(|p| p.digest(&family.slug))
        .map(str::to_string);
    let new_build_waiting = options
        .published
        .map(|_| found.verification.status == Status::Verified && found.sha256 != published_sha256);

    FamilyReport {
        family: family.slug.clone(),
        url: found.url,
        sha256: found.sha256,
        build_date: found.build_date,
        verification: found.verification,
        published_sha256,
        new_build_waiting,
        release: found.release,
    }
}

/// What one source resolved to, before it becomes a report line.
struct Found {
    url: Option<String>,
    sha256: Option<String>,
    build_date: Option<String>,
    verification: Verification,
    release: Option<Release>,
}

impl Found {
    fn failed(reason: impl Into<String>) -> Self {
        Self {
            url: None,
            sha256: None,
            build_date: None,
            verification: Verification::failed(reason),
            release: None,
        }
    }
}

fn check_build(source: &BuildSource) -> Found {
    if is_moving_url(&source.url) {
        return Found::failed(format!("{} names a moving build", source.url));
    }
    Found {
        url: Some(source.url.clone()),
        sha256: Some(source.sha256.to_ascii_lowercase()),
        build_date: None,
        verification: Verification::verified("digest pinned in the catalog"),
        release: None,
    }
}

fn check_vendor(fetch: &dyn Fetch, dir: &Path, v: &VendorSource) -> Found {
    let page = match fetch.get(&v.index_url) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => return Found::failed(format!("cannot read the index: {e}")),
    };

    let builds = match v.layout {
        Layout::ReleaseDirs => index::release_dirs(&page),
        Layout::DatedFiles => match Regex::new(&v.image) {
            Ok(re) => index::dated_files(&page, &re),
            Err(e) => return Found::failed(format!("image pattern is invalid: {e}")),
        },
    };
    let Some((id, link)) = builds.last() else {
        return Found::failed(format!("no dated build found at {}", v.index_url));
    };
    let target = Target::new(v, link);

    let (entries, verification) = verified_checksums(fetch, dir, v, &target);
    let build_date = Some(id.date.to_string());

    // A failed check withholds the digest; an unverified one still reports it.
    let digest = match (&entries, verification.status) {
        (_, Status::Failed) | (None, _) => None,
        (Some(entries), _) => match checksum::digest_for(entries, &target.image) {
            Ok(d) => Some(d),
            Err(e) => {
                return Found {
                    build_date,
                    verification: Verification::failed(e.to_string()),
                    ..Found::failed("")
                };
            }
        },
    };

    let url = target.image_url();
    if is_moving_url(&url) {
        return Found::failed(format!("{url} names a moving build"));
    }

    let release = match (&entries, verification.status, &v.manifest) {
        (Some(entries), Status::Verified, Some(manifest)) => {
            let previous = builds.iter().rev().nth(1);
            Some(release_info(
                fetch, dir, v, &target, entries, manifest, id, previous,
            ))
        }
        _ => None,
    };

    Found {
        url: Some(url),
        sha256: digest,
        build_date,
        verification,
        release,
    }
}

/// Where one build lives: the directory its files are in and the image's name.
struct Target {
    base: String,
    image: String,
}

impl Target {
    fn new(v: &VendorSource, link: &str) -> Self {
        match v.layout {
            Layout::ReleaseDirs => Self {
                base: format!("{}{link}", v.base_url()),
                image: v.image.clone(),
            },
            Layout::DatedFiles => Self {
                base: v.base_url().to_string(),
                image: link.to_string(),
            },
        }
    }

    fn file(&self, template: &str) -> String {
        format!("{}{}", self.base, template.replace("{image}", &self.image))
    }

    fn image_url(&self) -> String {
        format!("{}{}", self.base, self.image)
    }
}

/// Fetches the checksum file and checks its signature.
///
/// Returns the file's entries unless it could not be read, and the verdict:
/// verified, unverified (the vendor signs nothing) or failed.
fn verified_checksums(
    fetch: &dyn Fetch,
    dir: &Path,
    v: &VendorSource,
    target: &Target,
) -> (Option<Vec<Entry>>, Verification) {
    let checksum_url = target.file(&v.checksum_file);
    let body = match fetch.get(&checksum_url) {
        Ok(body) => body,
        Err(e) => {
            return (
                None,
                Verification::failed(format!("cannot fetch the checksum file: {e}")),
            );
        }
    };

    let Some(signature) = &v.signature else {
        let entries = checksum::parse(&String::from_utf8_lossy(&body));
        return (
            Some(entries),
            Verification::unverified("the source has no signature to check"),
        );
    };

    let key = match load_key(dir, signature.key()) {
        Ok(key) => key,
        Err(reason) => return (None, Verification::failed(reason)),
    };

    let text = match signature {
        Signature::Detached { file, .. } => {
            let sig_url = target.file(file);
            let sig = match fetch.get(&sig_url) {
                Ok(sig) => sig,
                Err(FetchError::NotFound(_)) => {
                    return (
                        None,
                        Verification::failed(format!("signature missing: {sig_url} not found")),
                    );
                }
                Err(e) => {
                    return (
                        None,
                        Verification::failed(format!("cannot fetch the signature: {e}")),
                    );
                }
            };
            if let Err(e) = key.verify_detached(&body, &sig) {
                return (None, Verification::failed(e.to_string()));
            }
            String::from_utf8_lossy(&body).into_owned()
        }
        Signature::Inline { .. } => match key.verify_inline(&String::from_utf8_lossy(&body)) {
            Ok(text) => text,
            Err(e) => return (None, Verification::failed(e.to_string())),
        },
    };

    (
        Some(checksum::parse(&text)),
        Verification::verified(format!(
            "signature of {} checks against pinned key {}",
            checksum_url,
            signature
                .key()
                .fingerprint
                .split_whitespace()
                .collect::<String>()
                .to_ascii_uppercase()
        )),
    )
}

fn load_key(dir: &Path, pin: &KeyPin) -> Result<PinnedKey, String> {
    let path = dir.join(&pin.file);
    let armored = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read pinned key {}: {e}", path.display()))?;
    PinnedKey::parse(&armored, &pin.fingerprint).map_err(|e| e.to_string())
}

/// Compares this build's package manifest with the previous build's. Both
/// manifests must match the digests of their own signed checksum files, so
/// the comparison rests on verified data or not at all.
#[allow(clippy::too_many_arguments)]
fn release_info(
    fetch: &dyn Fetch,
    dir: &Path,
    v: &VendorSource,
    target: &Target,
    entries: &[Entry],
    manifest: &str,
    id: &BuildId,
    previous: Option<&(BuildId, String)>,
) -> Release {
    let Some((previous_id, previous_link)) = previous else {
        return ubuntu::release(id, "none", id, None);
    };
    let comparison = (|| {
        let previous_target = Target::new(v, previous_link);
        let (previous_entries, verdict) = verified_checksums(fetch, dir, v, &previous_target);
        if verdict.status != Status::Verified {
            return None;
        }
        let new = manifest_of(fetch, target, entries, manifest)?;
        let old = manifest_of(fetch, &previous_target, &previous_entries?, manifest)?;
        Some(ubuntu::changed_packages(&old, &new))
    })();
    ubuntu::release(previous_id, previous_link, id, comparison)
}

/// A manifest, if it is the one its signed checksum file lists.
fn manifest_of(
    fetch: &dyn Fetch,
    target: &Target,
    entries: &[Entry],
    manifest: &str,
) -> Option<std::collections::BTreeMap<String, String>> {
    let expected = checksum::digest_for(entries, manifest).ok()?;
    let url = format!("{}{manifest}", target.base);
    let body = fetch.get(&url).ok()?;
    let actual = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(&body))
    };
    (actual == expected).then(|| ubuntu::parse_manifest(&String::from_utf8_lossy(&body)))
}

/// Downloads the image and hashes it; a family whose URL does not serve the
/// reported digest fails.
fn confirm_download(fetch: &dyn Fetch, found: &mut Found) {
    let (Some(url), Some(expected)) = (&found.url, &found.sha256) else {
        return;
    };
    match fetch.sha256(url) {
        Ok(actual) if &actual == expected => {}
        Ok(actual) => {
            found.verification = Verification::failed(format!(
                "{url} serves digest {actual}, not the reported {expected}"
            ));
            found.sha256 = None;
        }
        Err(e) => {
            found.verification = Verification::failed(format!("cannot download the image: {e}"));
            found.sha256 = None;
        }
    }
}
