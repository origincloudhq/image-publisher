//! The capacity metric, pushed to a Prometheus Pushgateway: nothing can
//! scrape the instance.

use std::time::Duration;

use anyhow::{Context, Result};
use ureq::tls::{RootCerts, TlsConfig};

use crate::cleanup::Kept;

pub fn render(kept: Kept) -> String {
    format!(
        "# TYPE image_publisher_clone_kept_snapshots gauge\n\
         image_publisher_clone_kept_snapshots {}\n\
         # TYPE image_publisher_clone_kept_snapshot_bytes gauge\n\
         image_publisher_clone_kept_snapshot_bytes {}\n",
        kept.snapshots,
        kept.gib << 30
    )
}

/// Replaces the family's group, so a family that is not pushed keeps its last
/// values.
pub fn push(gateway: &str, family: &str, kept: Kept) -> Result<()> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent();
    let base = gateway.trim_end_matches('/');
    agent
        .put(format!(
            "{base}/metrics/job/image_publisher/family/{family}"
        ))
        .header("Content-Type", "text/plain; version=0.0.4")
        .send(render(kept))
        // The URL may carry credentials, so the error must not repeat it.
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => anyhow::anyhow!("HTTP {code}"),
            _ => anyhow::anyhow!("cannot reach the gateway"),
        })
        .with_context(|| format!("cannot push the metrics of {family}"))?;
    Ok(())
}
