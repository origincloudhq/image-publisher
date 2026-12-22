mod common;

use common::{Fixtures, catalog, fixture_dir};
use image_publisher::catalog::{Catalog, Layout, Signature, Source};
use image_publisher::check::{self, Options};
use image_publisher::published::Published;
use image_publisher::report::{FamilyReport, ReleaseReason, Report, Status};

const ALMA: &str = "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/";
const ROCKY: &str = "https://dl.rockylinux.org/pub/rocky/9/images/x86_64/";
const NOBLE: &str = "https://cloud-images.ubuntu.com/releases/noble/release-20261017/";
const JAMMY: &str = "https://cloud-images.ubuntu.com/releases/jammy/release-20261109/";
const ORIGIN: &str = "https://packages.origincloud.eu/images/origin-linux-13/release-20261214/";

/// The families with a recording. The Kubernetes families are published like
/// `origin-linux-13`, which stands for all of our own images.
const RECORDED: [&str; 7] = [
    "ubuntu-24-04",
    "ubuntu-22-04",
    "ubuntu-24-04-minimal",
    "ubuntu-22-04-minimal",
    "almalinux-9",
    "rocky-9",
    "origin-linux-13",
];

fn run(fixtures: &Fixtures, slugs: &[&str]) -> Report {
    let slugs: Vec<String> = slugs.iter().map(|s| s.to_string()).collect();
    check::run(fixtures, &catalog(), &slugs, &Options::default())
}

fn one(fixtures: &Fixtures, slug: &str) -> FamilyReport {
    run(fixtures, &[slug]).families.remove(0)
}

fn reason(r: &FamilyReport) -> &str {
    &r.verification.reason
}

#[test]
fn every_recorded_family_verifies() {
    let report = run(&Fixtures::new(), &RECORDED);
    let got: Vec<_> = report
        .families
        .iter()
        .map(|f| {
            (
                f.family.as_str(),
                f.verification.status,
                f.build_date.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("ubuntu-24-04", Status::Verified, Some("2026-10-17")),
            ("ubuntu-22-04", Status::Verified, Some("2026-11-09")),
            ("ubuntu-24-04-minimal", Status::Verified, Some("2026-11-24")),
            ("ubuntu-22-04-minimal", Status::Verified, Some("2026-11-23")),
            ("almalinux-9", Status::Verified, Some("2026-11-16")),
            ("rocky-9", Status::Verified, Some("2026-11-12")),
            ("origin-linux-13", Status::Verified, Some("2026-12-14")),
        ]
    );
    assert!(report.all_verified());
}

#[test]
fn reported_urls_are_dated_and_carry_the_signed_digest() {
    let alma = one(&Fixtures::new(), "almalinux-9");
    assert_eq!(
        alma.url.as_deref(),
        Some(
            "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/AlmaLinux-9-GenericCloud-9.9-20261116.x86_64.qcow2"
        )
    );
    assert_eq!(
        alma.sha256.as_deref(),
        Some("50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb")
    );

    let rocky = one(&Fixtures::new(), "rocky-9");
    assert_eq!(
        rocky.url.as_deref(),
        Some(
            "https://dl.rockylinux.org/pub/rocky/9/images/x86_64/Rocky-9-GenericCloud-Base-9.9-20261112.0.x86_64.qcow2"
        )
    );
    assert_eq!(
        rocky.sha256.as_deref(),
        Some("4f88f4209de50813d8054ab97309e7169a580206a0c4ea04f375d36c4846d50e")
    );

    let noble = one(&Fixtures::new(), "ubuntu-24-04");
    assert_eq!(
        noble.url.as_deref(),
        Some(
            "https://cloud-images.ubuntu.com/releases/noble/release-20261017/ubuntu-24.04-server-cloudimg-amd64.img"
        )
    );
    assert_eq!(
        noble.sha256.as_deref(),
        Some("04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94")
    );
}

#[test]
fn our_newest_image_is_found_and_verified() {
    let r = one(&Fixtures::new(), "origin-linux-13");
    assert_eq!(r.verification.status, Status::Verified, "{}", reason(&r));
    assert_eq!(r.build_date.as_deref(), Some("2026-12-14"));
    assert_eq!(r.url, Some(format!("{ORIGIN}origin-linux-13-amd64.qcow2")));
    assert_eq!(
        r.sha256.as_deref(),
        Some("dc4e10c438a8779ecc65e3018475292ef88e69e4f2c02874fa092dbf50497506")
    );
}

#[test]
fn a_forged_signature_on_our_image_fails() {
    // A genuine signature, but by another key than our release key.
    let rocky_sig = Fixtures::recorded(&format!(
        "{ROCKY}Rocky-9-GenericCloud-Base-9.9-20261112.0.x86_64.qcow2.CHECKSUM.asc"
    ));
    let r = one(
        &Fixtures::new().replace(&format!("{ORIGIN}SHA256SUMS.asc"), rocky_sig),
        "origin-linux-13",
    );
    assert_eq!(r.verification.status, Status::Failed);
    assert!(reason(&r).contains("does not match"), "{}", reason(&r));
    assert_eq!(r.sha256, None);

    // Our genuine signature, over a changed digest.
    let url = format!("{ORIGIN}SHA256SUMS");
    let forged = String::from_utf8(Fixtures::recorded(&url))
        .unwrap()
        .replace("dc4e10c4", "deadbeef");
    let r = one(&Fixtures::new().replace(&url, forged), "origin-linux-13");
    assert_eq!(r.verification.status, Status::Failed);
    assert_eq!(r.sha256, None);
}

#[test]
fn no_url_names_a_moving_build() {
    for f in run(&Fixtures::new(), &RECORDED).families {
        let url = f.url.expect("every family has a url").to_lowercase();
        assert!(!url.contains("latest") && !url.contains("current"), "{url}");
    }
}

#[test]
fn a_changed_digest_fails_verification_and_withholds_the_digest() {
    let url = format!("{ALMA}CHECKSUM");
    let forged = String::from_utf8(Fixtures::recorded(&url))
        .unwrap()
        .replace("50e428e3", "deadbeef");
    let r = one(&Fixtures::new().replace(&url, forged), "almalinux-9");
    assert_eq!(r.verification.status, Status::Failed);
    assert!(
        reason(&r).contains("signature does not match"),
        "{}",
        reason(&r)
    );
    assert_eq!(r.sha256, None);
}

#[test]
fn a_changed_digest_fails_for_every_vendor_format() {
    for (slug, url) in [
        ("ubuntu-24-04", format!("{NOBLE}SHA256SUMS")),
        (
            "rocky-9",
            format!("{ROCKY}Rocky-9-GenericCloud-Base-9.9-20261112.0.x86_64.qcow2.CHECKSUM"),
        ),
    ] {
        let mut body = Fixtures::recorded(&url);
        body.extend_from_slice(b"# appended\n");
        let r = one(&Fixtures::new().replace(&url, body), slug);
        assert_eq!(r.verification.status, Status::Failed, "{slug}");
        assert_eq!(r.sha256, None, "{slug}");
    }
}

#[test]
fn a_missing_signature_fails_with_the_reason() {
    let sig = format!("{ALMA}CHECKSUM.asc");
    let r = one(&Fixtures::new().remove(&sig), "almalinux-9");
    assert_eq!(r.verification.status, Status::Failed);
    assert!(reason(&r).contains("signature missing"), "{}", reason(&r));
    assert!(reason(&r).contains("CHECKSUM.asc"));
    assert_eq!(r.sha256, None);
}

#[test]
fn a_signature_by_another_key_is_a_forgery() {
    // Rocky's genuine signature, over a different file and by another key.
    let rocky_sig = Fixtures::recorded(&format!(
        "{ROCKY}Rocky-9-GenericCloud-Base-9.9-20261112.0.x86_64.qcow2.CHECKSUM.asc"
    ));
    let r = one(
        &Fixtures::new().replace(&format!("{ALMA}CHECKSUM.asc"), rocky_sig),
        "almalinux-9",
    );
    assert_eq!(r.verification.status, Status::Failed);
    assert!(reason(&r).contains("does not match"), "{}", reason(&r));
}

#[test]
fn garbage_in_place_of_a_signature_fails() {
    let r = one(
        &Fixtures::new().replace(&format!("{ALMA}CHECKSUM.asc"), "not a signature"),
        "almalinux-9",
    );
    assert_eq!(r.verification.status, Status::Failed);
    assert_eq!(r.sha256, None);
}

#[test]
fn an_image_missing_from_the_signed_checksum_file_fails() {
    // Signed content that does not list the build is no proof of its digest.
    let r = one(
        &Fixtures::new().replace(
            "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/",
            r#"<a href="AlmaLinux-9-GenericCloud-9.9-20261201.x86_64.qcow2">new</a>"#,
        ),
        "almalinux-9",
    );
    assert_eq!(r.verification.status, Status::Failed);
    assert!(reason(&r).contains("not listed"), "{}", reason(&r));
}

#[test]
fn a_key_that_is_not_the_pinned_one_is_refused() {
    let mut catalog = catalog();
    catalog.dir = fixture_dir("inline"); // no keys/ there: unreadable key
    let r = check::check_family(
        &Fixtures::new(),
        &catalog.dir,
        catalog.family("almalinux-9").unwrap(),
        &Options::default(),
    );
    assert_eq!(r.verification.status, Status::Failed);
    assert!(reason(&r).contains("pinned key"), "{}", reason(&r));
}

#[test]
fn a_pinned_fingerprint_that_differs_from_the_key_file_is_refused() {
    let yaml = std::fs::read_to_string(common::root().join("catalog.yaml"))
        .unwrap()
        .replace(
            "BF18AC2876178908D6E71267D36CB86CB86B3716",
            "0000000000000000000000000000000000000001",
        );
    let catalog = Catalog::parse(&yaml, common::root()).unwrap();
    let r = check::check_family(
        &Fixtures::new(),
        &catalog.dir,
        catalog.family("almalinux-9").unwrap(),
        &Options::default(),
    );
    assert_eq!(r.verification.status, Status::Failed);
    assert!(reason(&r).contains("pins 0000"), "{}", reason(&r));
}

#[test]
fn a_source_without_a_signature_is_unverified_not_good() {
    let yaml = std::fs::read_to_string(common::root().join("catalog.yaml"))
        .unwrap()
        .replace(
            "signature: {kind: detached, file: CHECKSUM.asc, key: *almalinux_key}",
            "",
        );
    let catalog = Catalog::parse(&yaml, common::root()).unwrap();
    let r = check::check_family(
        &Fixtures::new(),
        &catalog.dir,
        catalog.family("almalinux-9").unwrap(),
        &Options::default(),
    );
    assert_eq!(r.verification.status, Status::Unverified);
    assert!(r.sha256.is_some());
    let published = Published::parse("{}").unwrap();
    let r = check::check_family(
        &Fixtures::new(),
        &catalog.dir,
        catalog.family("almalinux-9").unwrap(),
        &Options {
            published: Some(&published),
            ..Options::default()
        },
    );
    assert_eq!(
        r.new_build_waiting,
        Some(false),
        "an unverified build never waits"
    );
}

#[test]
fn an_unreachable_index_fails_one_family_and_not_the_others() {
    let fixtures = Fixtures::new().remove(ALMA);
    let report = run(&fixtures, &["almalinux-9", "rocky-9"]);
    assert_eq!(report.families[0].verification.status, Status::Failed);
    assert_eq!(report.families[1].verification.status, Status::Verified);
    assert!(!report.all_verified());
}

#[test]
fn published_digests_say_whether_a_new_build_waits() {
    let published = Published::parse(
        r#"{
          "almalinux-9": "50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb",
          "rocky-9": "0000000000000000000000000000000000000000000000000000000000000000"
        }"#,
    )
    .unwrap();
    let options = Options {
        published: Some(&published),
        ..Options::default()
    };
    let slugs = ["almalinux-9", "rocky-9", "ubuntu-24-04"].map(String::from);
    let report = check::run(&Fixtures::new(), &catalog(), &slugs, &options);
    let waiting: Vec<_> = report
        .families
        .iter()
        .map(|f| f.new_build_waiting)
        .collect();
    // Catalog order: ubuntu (nothing published yet), almalinux (current), rocky (stale).
    assert_eq!(waiting, [Some(true), Some(false), Some(true)]);
    assert_eq!(
        report.families[0].published_sha256, None,
        "nothing published yet"
    );
    assert_eq!(
        report.families[2].published_sha256.as_deref().map(str::len),
        Some(64)
    );
}

#[test]
fn without_published_the_report_has_no_waiting_field() {
    let json = serde_json::to_value(run(&Fixtures::new(), &["almalinux-9"])).unwrap();
    assert!(json["families"][0].get("new_build_waiting").is_none());
}

#[test]
fn ubuntu_says_why_a_build_was_made() {
    let noble = one(&Fixtures::new(), "ubuntu-24-04").release.unwrap();
    assert_eq!(noble.previous_build, "release-20260926");
    assert_eq!(noble.days_since_previous, 21);
    assert_eq!(noble.reason, ReleaseReason::Scheduled);
    assert!(noble.changed_packages > 0);

    let jammy = one(&Fixtures::new(), "ubuntu-22-04").release.unwrap();
    assert_eq!(jammy.days_since_previous, 3);
    assert_eq!(jammy.reason, ReleaseReason::Security);
}

#[test]
fn the_release_reason_rests_on_manifests_the_signed_files_vouch_for() {
    let url = format!("{JAMMY}ubuntu-22.04-server-cloudimg-amd64.manifest");
    let mut body = Fixtures::recorded(&url);
    body.extend_from_slice(b"injected\t1.0\n");
    let r = one(&Fixtures::new().replace(&url, body), "ubuntu-22-04");
    assert_eq!(
        r.verification.status,
        Status::Verified,
        "the image itself is unaffected"
    );
    assert_eq!(r.release.unwrap().reason, ReleaseReason::Unknown);
}

#[test]
fn non_ubuntu_families_have_no_release_section() {
    assert!(one(&Fixtures::new(), "rocky-9").release.is_none());
}

#[test]
fn a_build_source_reports_its_pinned_digest() {
    let yaml = "
families:
  - slug: ours-1
    default_user: ops
    boot_volume_gib: 8
    source:
      kind: build
      url: https://artifacts.example/ours/20261101/disk.img
      sha256: 50E428E36083531995DF84302268B95F0BF30DB1D5E6B931F73DC40642DD77BB
";
    let catalog = Catalog::parse(yaml, common::root()).unwrap();
    let report = check::run(&Fixtures::new(), &catalog, &[], &Options::default());
    let f = &report.families[0];
    assert_eq!(f.verification.status, Status::Verified);
    assert_eq!(
        f.sha256.as_deref(),
        Some("50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb")
    );
    assert_eq!(
        f.url.as_deref(),
        Some("https://artifacts.example/ours/20261101/disk.img")
    );
}

const INLINE_CATALOG: &str = "
families:
  - slug: inline-1
    default_user: u
    boot_volume_gib: 4
    source:
      kind: vendor
      layout: dated_files
      index_url: https://vendor.test/
      image: '^disk-(?P<date>\\d{8})\\.img$'
      checksum_file: CHECKSUM
      signature:
        kind: inline
        key: {file: test-key.asc, fingerprint: 6CF5E854F64B04EF55E2D5121D099389EE16896E}
";

fn inline_run(checksum: Option<Vec<u8>>) -> FamilyReport {
    let dir = fixture_dir("inline");
    let catalog = Catalog::parse(INLINE_CATALOG, dir.clone()).unwrap();
    let signed = checksum.unwrap_or_else(|| std::fs::read(dir.join("CHECKSUM")).unwrap());
    let fixtures = Fixtures::new()
        .replace(
            "https://vendor.test/",
            std::fs::read(dir.join("index.html")).unwrap(),
        )
        .replace("https://vendor.test/CHECKSUM", signed);
    check::check_family(
        &fixtures,
        &catalog.dir,
        &catalog.families[0],
        &Options::default(),
    )
}

#[test]
fn an_inline_signed_checksum_file_verifies() {
    let r = inline_run(None);
    assert_eq!(r.verification.status, Status::Verified, "{}", reason(&r));
    assert_eq!(
        r.url.as_deref(),
        Some("https://vendor.test/disk-20260101.img")
    );
    assert_eq!(
        r.sha256.as_deref(),
        Some("50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb")
    );
}

#[test]
fn a_changed_inline_signed_digest_fails() {
    let signed = std::fs::read_to_string(fixture_dir("inline").join("CHECKSUM"))
        .unwrap()
        .replace("50e428e3", "deadbeef");
    let r = inline_run(Some(signed.into_bytes()));
    assert_eq!(r.verification.status, Status::Failed);
    assert_eq!(r.sha256, None);
}

#[test]
fn an_unsigned_file_where_an_inline_signature_is_expected_fails() {
    let r = inline_run(Some(
        b"SHA256 (disk-20260101.img) = 50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb\n".to_vec(),
    ));
    assert_eq!(r.verification.status, Status::Failed);
    assert_eq!(r.sha256, None);
}

#[test]
fn the_shipped_catalog_matches_the_issue() {
    let c = catalog();
    let got: Vec<_> = c
        .families
        .iter()
        .map(|f| {
            (
                f.slug.as_str(),
                f.default_user.as_deref(),
                f.boot_volume_gib,
                f.config_schema_version,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("ubuntu-24-04", Some("ubuntu"), 4, None),
            ("ubuntu-22-04", Some("ubuntu"), 4, None),
            ("ubuntu-24-04-minimal", Some("ubuntu"), 4, None),
            ("ubuntu-22-04-minimal", Some("ubuntu"), 4, None),
            ("almalinux-9", Some("almalinux"), 10, None),
            ("rocky-9", Some("rocky"), 10, None),
            ("origin-linux-13", Some("debian"), 4, None),
            ("origin-linux-13-minimal", Some("debian"), 4, None),
            ("origin-linux-13-container", None, 10, Some(1)),
            ("kubernetes-1-35", Some("debian"), 10, None),
            ("kubernetes-1-36", Some("debian"), 10, None),
            ("kubernetes-1-37", Some("debian"), 10, None),
        ]
    );
}

#[test]
fn our_families_read_their_signed_index_like_a_vendors() {
    let c = catalog();
    for slug in [
        "origin-linux-13",
        "origin-linux-13-minimal",
        "origin-linux-13-container",
        "kubernetes-1-35",
        "kubernetes-1-36",
        "kubernetes-1-37",
    ] {
        let Source::Vendor(v) = &c.family(slug).unwrap().source else {
            panic!("{slug} is not a vendor source");
        };
        assert_eq!(v.layout, Layout::ReleaseDirs, "{slug}");
        assert_eq!(
            v.index_url,
            format!("https://packages.origincloud.eu/images/{slug}/index.html")
        );
        assert_eq!(v.image, format!("{slug}-amd64.qcow2"));
        assert_eq!(v.checksum_file, "SHA256SUMS", "{slug}");
        let Some(Signature::Detached { file, key }) = &v.signature else {
            panic!("{slug} has no detached signature");
        };
        assert_eq!(file, "SHA256SUMS.asc", "{slug}");
        assert_eq!(key.file, "keys/origincloud-release.asc", "{slug}");
        assert_eq!(key.fingerprint, "FEE6FD74A88C5DB8959F5A1B0BE6AF842E0B034A");
    }
}
