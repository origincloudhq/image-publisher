//! The launch probe, run as a configured command.
//!
//! The command gets the image's name in `PROBE_IMAGE` and an empty directory
//! in `PROBE_RESULTS_DIR`, and leaves one JSON result file there. The image
//! passes only when the command exits with 0 and the result says `passed`.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::platform::ProbeCheck;

#[derive(Deserialize)]
struct Answer {
    result: String,
    #[serde(default)]
    scenarios: Vec<Scenario>,
    #[serde(default)]
    run_errors: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Scenario {
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    cleanup: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    detail: String,
    status: String,
    error: Option<String>,
    reason: Option<String>,
}

/// Runs `command` for `image`, using `results`, which must be empty.
pub fn run(command: &Path, image: &str, results: &Path) -> Result<Vec<ProbeCheck>> {
    let status = Command::new(command)
        .env("PROBE_IMAGE", image)
        .env("PROBE_RESULTS_DIR", results)
        // Its output must not mix into the run's report on stdout.
        .stdout(std::io::stderr())
        .status()
        .with_context(|| format!("cannot run the probe {}", command.display()))?;

    let mut files = Vec::new();
    for entry in std::fs::read_dir(results)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json") {
            files.push(path);
        }
    }
    let [file] = files.as_slice() else {
        bail!(
            "the probe ({status}) left {} result files, not one",
            files.len()
        );
    };
    parse(&std::fs::read(file)?, status.success())
}

/// The checks in a result. A result that is not a pass always holds at least
/// one failed check.
pub fn parse(json: &[u8], exited_ok: bool) -> Result<Vec<ProbeCheck>> {
    let answer: Answer = serde_json::from_slice(json).context("unreadable probe result")?;
    let mut checks: Vec<ProbeCheck> = answer
        .scenarios
        .into_iter()
        .flat_map(|s| s.steps.into_iter().chain(s.cleanup))
        // A check the probe could not make says nothing either way.
        .filter(|s| s.status != "not_checked")
        .map(|s| ProbeCheck {
            passed: s.status == "passed",
            detail: s.error.or(s.reason).unwrap_or_default(),
            name: s.detail,
        })
        .collect();

    let passed = answer.result == "passed" && exited_ok;
    if !passed && checks.iter().all(|c| c.passed) {
        let errors: Vec<String> = answer.run_errors.iter().map(|e| e.to_string()).collect();
        checks.push(ProbeCheck {
            name: "probe run".into(),
            passed: false,
            detail: format!("result {}; {}", answer.result, errors.join("; ")),
        });
    }
    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(result: &str, status: &str) -> Vec<u8> {
        format!(
            r#"{{"result":"{result}","scenarios":[{{"steps":[
                {{"detail":"boots","status":"{status}","error":"no"}},
                {{"detail":"skipped","status":"not_checked"}}]}}]}}"#
        )
        .into_bytes()
    }

    #[test]
    fn passes_only_a_passed_result_from_a_successful_command() {
        let ok = parse(&answer("passed", "passed"), true).unwrap();
        assert!(ok.iter().all(|c| c.passed));
        let exit = parse(&answer("passed", "passed"), false).unwrap();
        assert!(exit.iter().any(|c| !c.passed));
        let blocked = parse(&answer("blocked", "passed"), true).unwrap();
        assert!(blocked.iter().any(|c| !c.passed));
    }

    #[test]
    fn names_the_failed_check() {
        let checks = parse(&answer("failed", "failed"), false).unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(
            (checks[0].name.as_str(), checks[0].passed),
            ("boots", false)
        );
    }
}
