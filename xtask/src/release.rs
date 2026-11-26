// SPDX-License-Identifier: Apache-2.0

//! Release helpers: checksums, SBOM and release notes.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

/// Options for `xtask release`.
#[derive(Clone, Debug, Default)]
pub struct ReleaseOptions {
    /// Directory containing release artifacts.
    pub dist_dir: PathBuf,
    /// Write a SHA256SUMS file.
    pub checksums: bool,
    /// Run `cargo cyclonedx` when available.
    pub sbom: bool,
    /// Write release notes to this path.
    pub notes: Option<PathBuf>,
    /// Version label used in release notes.
    pub version: String,
}

/// Runs release artifact preparation.
pub fn run(options: &ReleaseOptions) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    if options.checksums {
        let path = write_checksums(&options.dist_dir)?;
        notes.push(format!("wrote {}", path.display()));
    }
    if options.sbom {
        notes.push(generate_sbom(&options.dist_dir)?);
    }
    if let Some(path) = &options.notes {
        let notes_text = release_notes(&options.version)?;
        std::fs::write(path, notes_text)
            .with_context(|| format!("failed to write {}", path.display()))?;
        notes.push(format!("wrote {}", path.display()));
    }
    Ok(notes)
}

fn write_checksums(dist_dir: &Path) -> Result<PathBuf> {
    let mut files = Vec::new();
    collect_files(dist_dir, dist_dir, &mut files)?;
    files.sort();
    let output = dist_dir.join("SHA256SUMS");
    files.retain(|path| path != &output);
    if files.is_empty() {
        anyhow::bail!("no artifacts found in {}", dist_dir.display());
    }

    let mut text = String::new();
    for path in files {
        let bytes =
            std::fs::read(&path).with_context(|| format!("failed to read {}", path.display()))?;
        let digest = Sha256::digest(&bytes);
        let relative = path
            .strip_prefix(dist_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let _ = writeln!(text, "{}  {relative}", hex(&digest));
    }
    std::fs::write(&output, text)
        .with_context(|| format!("failed to write {}", output.display()))?;
    Ok(output)
}

fn collect_files(root: &Path, directory: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(directory)
        .with_context(|| format!("failed to read {}", directory.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, files)?;
        } else if path.is_file() && path != root.join("SHA256SUMS") {
            files.push(path);
        }
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn generate_sbom(dist_dir: &Path) -> Result<String> {
    let available = Command::new("cargo")
        .args(["cyclonedx", "--version"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !available {
        return Ok(
            "cargo-cyclonedx is not installed; SBOM generation skipped (install with `cargo install cargo-cyclonedx`)"
                .to_owned(),
        );
    }
    let workspace = workspace_root();
    let status = Command::new("cargo")
        .args([
            "cyclonedx",
            "--format",
            "json",
            "--output-prefix",
            "rm-sbom",
        ])
        .current_dir(&workspace)
        .status()
        .context("failed to run cargo cyclonedx")?;
    if !status.success() {
        anyhow::bail!("cargo cyclonedx failed with {status}");
    }

    let mut sboms = Vec::new();
    collect_sboms(&workspace, &mut sboms)?;
    if sboms.is_empty() {
        anyhow::bail!("cargo cyclonedx produced no SBOM files");
    }
    std::fs::create_dir_all(dist_dir)
        .with_context(|| format!("failed to create {}", dist_dir.display()))?;
    let mut copied = 0;
    for sbom in sboms {
        let name = sbom
            .file_name()
            .map(|name| name.to_owned())
            .unwrap_or_default();
        std::fs::copy(&sbom, dist_dir.join(name))
            .with_context(|| format!("failed to copy {}", sbom.display()))?;
        copied += 1;
    }
    Ok(format!(
        "wrote {copied} SBOM file(s) to {}",
        dist_dir.display()
    ))
}

fn collect_sboms(directory: &Path, output: &mut Vec<PathBuf>) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|name| name.to_str());
            if matches!(name, Some("target" | "dist" | ".git" | "node_modules")) {
                continue;
            }
            collect_sboms(&path, output)?;
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("rm-sbom") && name.ends_with(".json"))
        {
            output.push(path);
        }
    }
    Ok(())
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn release_notes(version: &str) -> Result<String> {
    let mut output = String::new();
    let _ = writeln!(output, "# Rmock Rust port {version}");
    let _ = writeln!(output);
    let _ = writeln!(output, "## Artifacts");
    let _ = writeln!(output);
    let _ = writeln!(output, "- `rmock` binaries for Linux, macOS and Windows");
    let _ = writeln!(output, "- Multi-arch container image");
    let _ = writeln!(output, "- `SHA256SUMS` and CycloneDX SBOM");
    let _ = writeln!(output);
    let _ = writeln!(output, "## Changes");
    let _ = writeln!(output);
    match git_log() {
        Some(log) if !log.trim().is_empty() => {
            output.push_str(&log);
            if !log.ends_with('\n') {
                output.push('\n');
            }
        }
        _ => {
            let _ = writeln!(
                output,
                "No git metadata available; see CHANGELOG.md for the release summary."
            );
        }
    }
    Ok(output)
}

fn git_log() -> Option<String> {
    let output = Command::new("git")
        .args(["log", "--oneline", "-20"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}
