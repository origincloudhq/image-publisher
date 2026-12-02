//! Deletes obsolete builds: first the public image, then the snapshot behind
//! it once no volume is cloned from it. Volumes are never flattened.
//!
//! No state is kept between runs. A snapshot is tagged with its family and
//! build when it is taken, so one that outlives its image is found again.

use serde::Serialize;

use crate::catalog::Family;
use crate::platform::{Deletion, Platform, PublicImage, State};

/// A family's newest builds that are never deleted, however old.
const ALWAYS_KEPT: usize = 2;

#[derive(Debug, Default, Serialize)]
pub struct Cleanup {
    pub deleted_images: Vec<String>,
    pub deleted_snapshots: Vec<String>,
    /// Snapshots kept only because of clones; `None` when this run could not
    /// tell for all of them.
    pub kept: Option<Kept>,
    pub errors: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub snapshots: u64,
    /// The sum of their provisioned sizes.
    pub gib: u64,
}

/// One failure never stops the family's other deletions.
pub fn run(platform: &dyn Platform, family: &Family) -> Cleanup {
    let mut done = Cleanup::default();
    // Both lists first: nothing is deleted on half the picture.
    let listed = platform
        .images(family)
        .and_then(|images| Ok((images, platform.snapshots(family)?)));
    let (mut images, snapshots) = match listed {
        Ok(listed) => listed,
        Err(e) => {
            done.errors.push(format!("{e:#}"));
            return done;
        }
    };

    images.sort_by_key(|i| std::cmp::Reverse(i.created));
    let obsolete: Vec<PublicImage> = images
        .iter()
        .skip(ALWAYS_KEPT)
        .filter(|i| i.obsolete && i.state != State::Current)
        .cloned()
        .collect();
    for image in obsolete {
        let same = |sha256: &str| sha256.eq_ignore_ascii_case(&image.source_sha256);
        // Deleting it would lose track of its snapshot for good.
        if !snapshots.iter().any(|s| same(&s.source_sha256)) {
            done.errors.push(format!(
                "{} is obsolete but kept: no tagged snapshot of its build",
                image.name
            ));
            continue;
        }
        match platform.delete_image(&image.name) {
            Ok(()) => {
                images.retain(|i| i.name != image.name);
                done.deleted_images.push(image.name);
            }
            Err(e) => done.errors.push(format!("{e:#}")),
        }
    }

    let mut kept = Kept::default();
    let mut known = true;
    let unused = snapshots.iter().filter(|s| {
        !images
            .iter()
            .any(|i| i.source_sha256.eq_ignore_ascii_case(&s.source_sha256))
    });
    for snapshot in unused {
        match platform.delete_snapshot(snapshot) {
            Ok(Deletion::Deleted) => done.deleted_snapshots.push(snapshot.name.clone()),
            Ok(Deletion::HasClones) => {
                kept.snapshots += 1;
                kept.gib += snapshot.size_gib;
            }
            Err(e) => {
                known = false;
                done.errors.push(format!("{e:#}"));
            }
        }
    }
    done.kept = known.then_some(kept);
    done
}
