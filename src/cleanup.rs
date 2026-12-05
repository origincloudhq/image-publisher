//! Deletes obsolete builds: first the public image, then the snapshot behind
//! it once no volume is cloned from it, then the staging volume the snapshot
//! was taken of. Cloned volumes are never flattened.
//!
//! The platform refuses to delete a volume while a snapshot of it exists, so a
//! published build's staging volume lives as long as its snapshot. One that no
//! snapshot was taken of (the run failed first) is deleted by the same run.
//!
//! No state is kept between runs. Staging volumes and snapshots are tagged
//! when they are made, so one that is left over is found again.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::catalog::Family;
use crate::platform::{Deletion, Platform, PublicImage, Snapshot, State};

/// A family's newest builds that are never deleted, however old.
const ALWAYS_KEPT: usize = 2;

#[derive(Debug, Default, Serialize)]
pub struct Cleanup {
    pub deleted_images: Vec<String>,
    pub deleted_snapshots: Vec<String>,
    pub deleted_volumes: Vec<String>,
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
    // Volumes of the snapshots deleted now. Those imported before volumes
    // were tagged are found only this way.
    let mut freed = Vec::new();
    for snapshot in unused {
        match platform.delete_snapshot(snapshot) {
            Ok(Deletion::Deleted) => {
                done.deleted_snapshots.push(snapshot.name.clone());
                freed.extend(snapshot.source_volume.clone());
            }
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
    delete_volumes(platform, family, &snapshots, freed, &mut done);
    done
}

/// Deletes the staging volumes no remaining snapshot was taken of.
fn delete_volumes(
    platform: &dyn Platform,
    family: &Family,
    snapshots: &[Snapshot],
    freed: Vec<String>,
    done: &mut Cleanup,
) {
    let mut volumes: BTreeSet<String> = freed.into_iter().collect();
    match platform.volumes(family) {
        Ok(tagged) => volumes.extend(tagged),
        Err(e) => done.errors.push(format!("{e:#}")),
    }
    for snapshot in snapshots {
        if !done.deleted_snapshots.contains(&snapshot.name)
            && let Some(held) = &snapshot.source_volume
        {
            volumes.remove(held);
        }
    }
    for volume in volumes {
        match platform.delete_volume(&volume) {
            Ok(()) => done.deleted_volumes.push(volume),
            Err(e) => done.errors.push(format!("{e:#}")),
        }
    }
}
