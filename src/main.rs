use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use image_publisher::catalog::Catalog;
use image_publisher::check::{self, Options};
use image_publisher::fetch::HttpFetch;
use image_publisher::published::Published;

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
