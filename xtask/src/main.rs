//! Repository maintenance. Run with `cargo xtask <command>`.

mod policy;
mod report;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Enforce the asset policy: the repository holds only small text files
    /// we wrote. Checks tracked and untracked-but-not-ignored files.
    Policy {
        /// Check only what is staged for commit (used by the pre-commit hook).
        #[arg(long)]
        staged: bool,
    },
    /// Point git at .githooks/ so every commit runs the policy check.
    InstallHooks,
    /// Summarize JSONL frame telemetry and captured PNG screenshots from a run directory.
    Report {
        /// Path to a run directory (containing telemetry.jsonl / frame-*.png) or a telemetry JSONL file.
        run: PathBuf,
        /// Optional baseline run directory to compare performance deltas and frame PSNR/MAE against.
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// Format tables in GitHub Markdown instead of plain terminal output.
        #[arg(long)]
        markdown: bool,
    },
}

fn main() -> Result<()> {
    let root = workspace_root();
    match Cli::parse().command {
        Cmd::Policy { staged } => policy::run(&root, staged),
        Cmd::Report {
            run,
            baseline,
            markdown,
        } => report::run(&run, baseline.as_deref(), markdown),
        Cmd::InstallHooks => {
            let status = Command::new("git")
                .args(["config", "core.hooksPath", ".githooks"])
                .current_dir(&root)
                .status()
                .context("running git")?;
            anyhow::ensure!(
                status.success(),
                "git config failed (is this a git repository?)"
            );
            println!("hooks installed: commits now run `cargo xtask policy --staged`");
            Ok(())
        }
    }
}

fn workspace_root() -> PathBuf {
    // Cargo can reuse an xtask built in a sibling worktree. At run time it
    // supplies the manifest directory of the checkout that invoked the alias.
    if let Some(manifest) = std::env::var_os("CARGO_MANIFEST_DIR")
        && let Some(root) = Path::new(&manifest).parent()
        && root.join(".victory-root").is_file()
    {
        return root.to_owned();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .into()
}
