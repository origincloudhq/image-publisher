use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use clap::{Args, Parser, Subcommand};

use image_publisher::catalog::Catalog;
use image_publisher::check::{self, Options};
use image_publisher::cloud::{Cloud, Config};
use image_publisher::fetch::HttpFetch;
use image_publisher::heartbeat::Heartbeat;
use image_publisher::metrics;
use image_publisher::published::Published;
use image_publisher::run as publisher;

/// Keeps Origin Cloud's public image families current.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find each family's newest build and check that it is the vendor's.
    ///
    /// Prints a JSON report. The exit status is 1 when any family is not
    /// verified, 0 when all are.
    Check {
        /// The catalog file.
        #[arg(long, default_value = "catalog.yaml")]
        catalog: PathBuf,
        /// A JSON or YAML map of family slug to the digest last published;
        /// the report then says per family whether a new build is waiting.
        #[arg(long)]
        published: Option<PathBuf>,
        /// Check only this family (repeatable).
        #[arg(long = "family")]
        families: Vec<String>,
        /// Also download each image and hash it, to prove the URL serves the
        /// reported digest. Transfers gigabytes.
        #[arg(long)]
        verify_download: bool,
    },
    /// Publish, probe and promote each family's new verified build, delete
    /// obsolete builds, then report to the heartbeat. Meant to run once a day.
    ///
    /// Prints a JSON report. The exit status is 1 when anything needs
    /// attention.
    Run(RunArgs),
}

#[derive(Args)]
struct RunArgs {
    /// The catalog file.
    #[arg(long, default_value = "catalog.yaml")]
    catalog: PathBuf,
    /// The operator API's base URL.
    #[arg(long, env = "IMAGE_PUBLISHER_OPERATOR_URL")]
    operator_url: String,
    /// The storage API's base URL.
    #[arg(
        long,
        env = "IMAGE_PUBLISHER_STORAGE_URL",
        default_value = "https://pvs.origincloudapis.eu"
    )]
    storage_url: String,
    /// The instance metadata service.
    #[arg(
        long,
        env = "IMAGE_PUBLISHER_METADATA_URL",
        default_value = "http://169.254.169.254"
    )]
    metadata_url: String,
    /// The staging project builds are imported into.
    #[arg(long, env = "IMAGE_PUBLISHER_PROJECT")]
    project: String,
    /// The staging zone.
    #[arg(long, env = "IMAGE_PUBLISHER_ZONE")]
    zone: String,
    /// The id of the staging project's organisation.
    #[arg(long, env = "IMAGE_PUBLISHER_ORGANIZATION")]
    organization: String,
    /// The executable that probes an image. See README.md.
    #[arg(long, env = "IMAGE_PUBLISHER_PROBE_COMMAND")]
    probe_command: PathBuf,
    /// Pinged after the run; `/fail` is appended when something is wrong.
    #[arg(long, env = "IMAGE_PUBLISHER_HEARTBEAT_URL", hide_env_values = true)]
    heartbeat_url: String,
    /// A Prometheus Pushgateway for the capacity metric; without it, none is
    /// pushed.
    #[arg(long, env = "IMAGE_PUBLISHER_METRICS_URL", hide_env_values = true)]
    metrics_url: Option<String>,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    match Cli::parse().command {
        Command::Run(args) => publish(args),
        Command::Check {
            catalog,
            published,
            families,
            verify_download,
        } => {
            let catalog = Catalog::load(&catalog)?;
            for slug in &families {
                if catalog.family(slug).is_none() {
                    bail!("no family {slug} in the catalog");
                }
            }
            let published = published.as_deref().map(Published::load).transpose()?;
            let options = Options {
                published: published.as_ref(),
                verify_download,
            };
            let report = check::run(&HttpFetch::new(), &catalog, &families, &options);
            println!(
                "{}",
                serde_json::to_string_pretty(&report).context("cannot write the report")?
            );
            Ok(if report.all_verified() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
    }
}

fn publish(args: RunArgs) -> Result<ExitCode> {
    let catalog = Catalog::load(&args.catalog)?;
    // A probe that cannot run would leave images published and never promoted.
    if !args.probe_command.is_file() {
        bail!("no probe command at {}", args.probe_command.display());
    }
    let checked = check::run(&HttpFetch::new(), &catalog, &[], &Options::default());
    let cloud = Cloud::new(Config {
        operator_url: args.operator_url,
        storage_url: args.storage_url,
        metadata_url: args.metadata_url,
        project: args.project,
        zone: args.zone,
        organization: args.organization,
        probe_command: args.probe_command,
        poll_interval: Duration::from_secs(10),
    });
    let report = publisher::run(&cloud, &catalog, &checked, Utc::now().date_naive());
    println!("{}", serde_json::to_string_pretty(&report)?);
    let problems = report.problems();
    for problem in &problems {
        eprintln!("{problem}");
    }
    // For capacity planning only: a failed push is logged, not alerted on.
    if let Some(gateway) = args.metrics_url.as_deref().filter(|u| !u.is_empty()) {
        for f in &report.families {
            if let Some(kept) = f.cleanup.as_ref().and_then(|c| c.kept)
                && let Err(e) = metrics::push(gateway, &f.family, kept)
            {
                eprintln!("warning: {e:#}");
            }
        }
    }
    Heartbeat::new(args.heartbeat_url)
        .ping(&problems)
        .context("the run finished but could not report it")?;
    Ok(ExitCode::from(u8::from(!problems.is_empty())))
}
