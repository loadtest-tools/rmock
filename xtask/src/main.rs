// SPDX-License-Identifier: Apache-2.0

mod release;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "xtask", about = "Rmock Rust port developer tasks")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Prepare release artifacts: checksums, SBOM and release notes.
    Release {
        /// Directory containing release artifacts.
        #[arg(long, default_value = "dist")]
        dist_dir: PathBuf,
        /// Write SHA256SUMS for all files in the artifact directory.
        #[arg(long)]
        checksums: bool,
        /// Generate a CycloneDX SBOM when cargo-cyclonedx is installed.
        #[arg(long)]
        sbom: bool,
        /// Write release notes to this path.
        #[arg(long)]
        notes: Option<PathBuf>,
        /// Version label used in release notes.
        #[arg(long, default_value = env!("CARGO_PKG_VERSION"))]
        version: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Release {
            dist_dir,
            checksums,
            sbom,
            notes,
            version,
        } => {
            let options = release::ReleaseOptions {
                dist_dir,
                checksums,
                sbom,
                notes,
                version,
            };
            for note in release::run(&options)? {
                println!("{note}");
            }
            Ok(())
        }
    }
}
