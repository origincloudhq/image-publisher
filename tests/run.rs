//! `run` against a fake platform and the recorded vendor responses.

mod common;

use std::cell::RefCell;

use anyhow::Result;
use chrono::{DateTime, NaiveDate, Utc};
use image_publisher::catalog::Family;
use image_publisher::check::{self, Options};
use image_publisher::cleanup::Kept;
use image_publisher::heartbeat::Heartbeat;
use image_publisher::platform::{
    Build, Deletion, Platform, ProbeCheck, PublicImage, Snapshot, State,
};
use image_publisher::report::Report;
use image_publisher::run::{self, Outcome, RunReport};

use common::Fixtures;

const FAMILY: &str = "almalinux-9";
const SIGNATURE: &str = "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/CHECKSUM.asc";

#[derive(Default)]
struct Fake {
    images: RefCell<Vec<PublicImage>>,
    probe_fails: bool,
    published: RefCell<usize>,
    snapshots: RefCell<Vec<Snapshot>>,
    /// Snapshots with clones.
    cloned: RefCell<Vec<String>>,
    /// Images and volumes whose deletion fails.
    stuck: Vec<String>,
    /// Tagged staging volumes.
    volumes: RefCell<Vec<String>>,
    /// Publishing fails after the import, before a snapshot exists.
    snapshot_fails: bool,
}

impl Platform for Fake {
    fn images(&self, _: &Family) -> Result<Vec<PublicImage>> {
        Ok(self.images.borrow().clone())
    }
    fn publish(&self, _: &Family, build: &Build) -> Result<String> {
        self.volumes.borrow_mut().push("vol-new".into());
        anyhow::ensure!(!self.snapshot_fails, "the snapshot failed");
        self.snapshots.borrow_mut().push(Snapshot {
            name: "snap-new".into(),
            family: FAMILY.into(),
            source_sha256: build.sha256.clone(),
            size_gib: 10,
            protected: true,
            source_volume: Some("vol-new".into()),
        });
        *self.published.borrow_mut() += 1;
        self.images.borrow_mut().push(PublicImage {
            name: "new".into(),
            source_sha256: build.sha256.clone(),
            state: State::Unpromoted,
            obsolete: false,
            created: Utc::now(),
        });
        Ok("new".into())
    }
    fn probe(&self, _: &Family, _: &str) -> Result<Vec<ProbeCheck>> {
        Ok(vec![ProbeCheck {
            name: "boots".into(),
            passed: !self.probe_fails,
            detail: "detail".into(),
        }])
    }
    fn promote(&self, _: &Family, name: &str) -> Result<()> {
        for i in self.images.borrow_mut().iter_mut() {
            if i.name == name {
                i.state = State::Current;
            } else if i.state == State::Current {
                i.state = State::Retired;
            }
        }
        Ok(())
    }
    fn delete_image(&self, name: &str) -> Result<()> {
        anyhow::ensure!(
            !self.stuck.iter().any(|s| s == name),
            "cannot delete {name}"
        );
        self.images.borrow_mut().retain(|i| i.name != name);
        Ok(())
    }
    fn snapshots(&self, _: &Family) -> Result<Vec<Snapshot>> {
        Ok(self.snapshots.borrow().clone())
    }
    fn delete_snapshot(&self, snapshot: &Snapshot) -> Result<Deletion> {
        if self.cloned.borrow().contains(&snapshot.name) {
            return Ok(Deletion::HasClones);
        }
        self.snapshots
            .borrow_mut()
            .retain(|s| s.name != snapshot.name);
        Ok(Deletion::Deleted)
    }
    fn volumes(&self, _: &Family) -> Result<Vec<String>> {
        Ok(self.volumes.borrow().clone())
    }
    fn delete_volume(&self, name: &str) -> Result<()> {
        anyhow::ensure!(
            !self.stuck.iter().any(|s| s == name),
            "cannot delete {name}"
        );
        // As the platform does.
        anyhow::ensure!(
            !self
                .snapshots
                .borrow()
                .iter()
                .any(|s| s.source_volume.as_deref() == Some(name)),
            "{name} still has a snapshot"
        );
        self.volumes.borrow_mut().retain(|v| v != name);
        Ok(())
    }
}

/// A build `day` days after the epoch, with its snapshot.
fn add(fake: &Fake, name: &str, day: i64, state: State, obsolete: bool) {
    let source_sha256 = format!("{day:064}");
    fake.images.borrow_mut().push(PublicImage {
        name: name.into(),
        source_sha256: source_sha256.clone(),
        state,
        obsolete,
        created: DateTime::from_timestamp(day * 86_400, 0).unwrap(),
    });
    fake.snapshots.borrow_mut().push(Snapshot {
        name: format!("snap-{name}"),
        family: FAMILY.into(),
        source_sha256,
        size_gib: 10,
        protected: true,
        source_volume: Some(format!("vol-{name}")),
    });
}

/// Three obsolete builds, of which `b` is the second newest build of all.
fn aged() -> Fake {
    let fake = Fake::default();
    add(&fake, "b", 3, State::Retired, true);
    add(&fake, "x", 1, State::Retired, true);
    add(&fake, "y", 2, State::Retired, true);
    add(&fake, "c", 4, State::Current, false);
    fake
}

fn names(fake: &Fake) -> Vec<String> {
    fake.images
        .borrow()
        .iter()
        .map(|i| i.name.clone())
        .collect()
}

fn cleaned(fake: &Fake) -> image_publisher::cleanup::Cleanup {
    let catalog = common::catalog();
    image_publisher::cleanup::run(fake, catalog.family(FAMILY).unwrap())
}

#[test]
fn obsolete_builds_are_deleted_but_never_the_two_newest() {
    let fake = aged();
    let done = cleaned(&fake);
    assert_eq!(names(&fake), ["b", "c"]);
    assert_eq!(done.deleted_snapshots, ["snap-x", "snap-y"]);
    assert_eq!(done.kept, Some(Kept::default()));
    assert!(done.errors.is_empty());
}

#[test]
fn a_cloned_snapshot_is_counted_and_deleted_once_free() {
    let fake = aged();
    fake.cloned.borrow_mut().push("snap-x".into());
    let first = cleaned(&fake);
    assert_eq!(names(&fake), ["b", "c"]);
    assert_eq!(first.deleted_snapshots, ["snap-y"]);
    assert_eq!(
        first.kept,
        Some(Kept {
            snapshots: 1,
            gib: 10
        })
    );
    assert!(first.errors.is_empty());

    fake.cloned.borrow_mut().clear();
    let second = cleaned(&fake);
    assert_eq!(second.deleted_snapshots, ["snap-x"]);
    assert_eq!(second.kept, Some(Kept::default()));
}

#[test]
fn a_failed_deletion_alerts_and_spares_the_rest() {
    let fake = Fake {
        stuck: vec!["x".into()],
        ..aged()
    };
    let report = run_on(&fake, &Fixtures::new().replace(SIGNATURE, "forged"), SOON);
    assert_eq!(names(&fake), ["b", "x", "c"]);
    let cleanup = report.families[0].cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_snapshots, ["snap-y"]);
    assert!(
        report
            .problems()
            .iter()
            .any(|p| p.contains("cleanup: cannot delete x"))
    );
}

#[test]
fn an_image_without_a_tagged_snapshot_is_kept() {
    let fake = aged();
    fake.snapshots.borrow_mut().retain(|s| s.name != "snap-x");
    let done = cleaned(&fake);
    assert_eq!(names(&fake), ["b", "x", "c"]);
    assert!(done.errors[0].contains("no tagged snapshot"));
}

#[test]
fn a_volume_is_deleted_after_its_snapshot_even_if_untagged() {
    let fake = aged();
    fake.cloned.borrow_mut().push("snap-x".into());
    // `y`'s volume is not listed, as one imported before volumes were tagged.
    fake.volumes
        .borrow_mut()
        .extend(["vol-x".into(), "vol-c".into()]);
    let done = cleaned(&fake);
    assert_eq!(done.deleted_volumes, ["vol-y"]);
    assert!(done.errors.is_empty(), "{:?}", done.errors);

    fake.cloned.borrow_mut().clear();
    assert_eq!(cleaned(&fake).deleted_volumes, ["vol-x"]);
    assert_eq!(*fake.volumes.borrow(), ["vol-c"]);
}

#[test]
fn a_published_build_keeps_its_volume_while_its_snapshot_exists() {
    let fake = with_current();
    let report = run_on(&fake, &Fixtures::new(), SOON);
    assert!(report.problems().is_empty());
    assert_eq!(*fake.volumes.borrow(), ["vol-new"]);
}

#[test]
fn a_run_that_fails_after_the_import_deletes_the_volume() {
    let fake = Fake {
        snapshot_fails: true,
        ..with_current()
    };
    let report = run_on(&fake, &Fixtures::new(), SOON);
    assert!(matches!(report.families[0].outcome, Outcome::Error { .. }));
    let cleanup = report.families[0].cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_volumes, ["vol-new"]);
    assert!(fake.volumes.borrow().is_empty());
}

#[test]
fn a_failed_volume_deletion_is_reported() {
    let fake = Fake {
        snapshot_fails: true,
        stuck: vec!["vol-new".into()],
        ..with_current()
    };
    let report = run_on(&fake, &Fixtures::new(), SOON);
    let cleanup = report.families[0].cleanup.as_ref().unwrap();
    assert!(cleanup.deleted_volumes.is_empty());
    assert_eq!(cleanup.errors, ["cannot delete vol-new"]);
}

fn with_current() -> Fake {
    let fake = Fake::default();
    fake.images.borrow_mut().push(PublicImage {
        name: "old".into(),
        source_sha256: "0".repeat(64),
        state: State::Current,
        obsolete: false,
        created: DateTime::UNIX_EPOCH,
    });
    fake
}

fn checked(fetch: &Fixtures) -> Report {
    check::run(
        fetch,
        &common::catalog(),
        &[FAMILY.to_string()],
        &Options::default(),
    )
}

fn run_on(fake: &Fake, fetch: &Fixtures, today: &str) -> RunReport {
    let today: NaiveDate = today.parse().unwrap();
    run::run(fake, &common::catalog(), &checked(fetch), today)
}

/// A day on which the recorded build is not yet stale.
const SOON: &str = "2026-11-17";

fn states(fake: &Fake) -> Vec<State> {
    fake.images.borrow().iter().map(|i| i.state).collect()
}

#[test]
fn a_new_build_is_published_and_promoted_once() {
    let fake = with_current();
    let first = run_on(&fake, &Fixtures::new(), SOON);
    assert!(matches!(
        first.families[0].outcome,
        Outcome::Promoted { .. }
    ));
    assert!(first.problems().is_empty());
    assert_eq!(states(&fake), [State::Retired, State::Current]);

    let second = run_on(&fake, &Fixtures::new(), "2026-12-30");
    assert!(matches!(second.families[0].outcome, Outcome::NothingNew));
    assert!(second.problems().is_empty());
    assert_eq!(*fake.published.borrow(), 1);
}

#[test]
fn a_failed_probe_keeps_the_current_image_and_keeps_alerting() {
    let fake = Fake {
        probe_fails: true,
        ..with_current()
    };
    for _ in 0..2 {
        let report = run_on(&fake, &Fixtures::new(), SOON);
        let problems = report.problems();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("probe failed: new"), "{problems:?}");
        assert!(problems[0].contains("boots"), "{problems:?}");
    }
    assert_eq!(states(&fake), [State::Current, State::Unpromoted]);
    assert_eq!(*fake.published.borrow(), 1);
}

#[test]
fn a_forged_signature_publishes_nothing_and_alerts() {
    let fake = with_current();
    let fetch = Fixtures::new().replace(SIGNATURE, "forged");
    let report = run_on(&fake, &fetch, SOON);
    assert!(matches!(
        report.families[0].outcome,
        Outcome::NotVerified { .. }
    ));
    assert!(report.problems()[0].contains("not verified"));
    assert_eq!(*fake.published.borrow(), 0);
}

#[test]
fn a_build_waiting_seven_days_is_stale() {
    let fake = Fake {
        probe_fails: true,
        ..with_current()
    };
    let before = run_on(&fake, &Fixtures::new(), "2026-11-22");
    assert_eq!(before.families[0].stale_days, None);
    let after = run_on(&fake, &Fixtures::new(), "2026-11-23");
    assert_eq!(after.families[0].stale_days, Some(7));
    assert!(
        after
            .problems()
            .iter()
            .any(|p| p.contains("unpublished for 7 days"))
    );
}

#[test]
fn problems_go_to_the_failure_endpoint() {
    let heartbeat = Heartbeat::new("https://example.test/beat/");
    assert_eq!(heartbeat.target(&[]), "https://example.test/beat");
    assert_eq!(
        heartbeat.target(&["x".into()]),
        "https://example.test/beat/fail"
    );
}
