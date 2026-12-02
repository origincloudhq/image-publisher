//! `run` against a fake platform and the recorded vendor responses.

mod common;

use std::cell::RefCell;

use anyhow::Result;
use chrono::NaiveDate;
use image_publisher::catalog::Family;
use image_publisher::check::{self, Options};
use image_publisher::heartbeat::Heartbeat;
use image_publisher::platform::{Build, Platform, ProbeCheck, PublicImage, State};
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
}

impl Platform for Fake {
    fn images(&self, _: &Family) -> Result<Vec<PublicImage>> {
        Ok(self.images.borrow().clone())
    }
    fn publish(&self, _: &Family, build: &Build) -> Result<String> {
        *self.published.borrow_mut() += 1;
        self.images.borrow_mut().push(PublicImage {
            name: "new".into(),
            source_sha256: build.sha256.clone(),
            state: State::Unpromoted,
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
}

fn with_current() -> Fake {
    let fake = Fake::default();
    fake.images.borrow_mut().push(PublicImage {
        name: "old".into(),
        source_sha256: "0".repeat(64),
        state: State::Current,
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
