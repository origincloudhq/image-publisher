//! Alerting by push: a heartbeat URL is pinged after each finished run, and
//! its failure endpoint when something needs attention. A run that never
//! finishes pings nothing, which the heartbeat service notices.

use std::time::Duration;

use anyhow::{Result, anyhow};

pub struct Heartbeat {
    url: String,
}

impl Heartbeat {
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into() }
    }

    /// Where a run with these problems reports.
    pub fn target(&self, problems: &[String]) -> String {
        let base = self.url.trim_end_matches('/');
        if problems.is_empty() {
            base.to_string()
        } else {
            format!("{base}/fail")
        }
    }

    pub fn ping(&self, problems: &[String]) -> Result<()> {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        // The URL is a secret of sorts, so errors must not repeat it.
        agent
            .post(self.target(problems))
            .send(problems.join("\n"))
            .map_err(|e| match e {
                ureq::Error::StatusCode(code) => anyhow!("the heartbeat answered HTTP {code}"),
                _ => anyhow!("cannot reach the heartbeat"),
            })?;
        Ok(())
    }
}
