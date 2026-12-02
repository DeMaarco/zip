//! Repository maintenance. Run with `cargo xtask <command>`.

mod agility;
mod compare;
mod fidelityfx;
mod policy;
mod runlog;
#[cfg(test)]
mod switches;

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
    /// Fetch the D3D12 Agility SDK runtime (Microsoft's NuGet package,
    /// pinned and hash-checked) into `<target>/<profile>/D3D12/` beside
    /// zip.exe. Needed on Windows 10, whose in-box D3D12 stops at shader
    /// model 6.5.
    Agility {
        /// Cargo's target folder. Default: `CARGO_TARGET_DIR`, else `target`.
        #[arg(long)]
        target_dir: Option<PathBuf>,
    },
    /// Put AMD's PC FSR upscaler and frame generation DLLs (FSR SDK
    /// v2.4.0, signed, hash-checked) in `fidelityfx/`, where `zip` and the
    /// launcher look for them, where one is missing or another build.
    Fidelityfx,
    /// Build `zip` and `zip-launcher` (release) and put
    /// `zip-launcher.exe` in the project root, where it finds the build;
    /// first, `fidelityfx` if a DLL there is missing.
    Build {
        /// Build `zip` with the diagnostics profile too (`--profile diag
        /// --features diagnostics`); the launcher offers both.
        #[arg(long)]
        diag: bool,
    },
    /// What a run's log says, in a few lines: frame rate while playing,
    /// the card's memory, dropped draws and why, the pipelines the title
    /// went without, warnings.
    Log {
        /// The log. Default: `logs/run.log`, where the launcher writes it.
        path: Option<PathBuf>,
    },
    /// Two runs' logs side by side: the last minute of play of each, and
    /// what makes the comparison unfair.
    Compare {
        /// The earlier log. Default: `logs/run.prev.log`.
        old: Option<PathBuf>,
        /// The later log. Default: `logs/run.log`.
        new: Option<PathBuf>,
        /// Seconds of play compared, counted back from its end.
        #[arg(long, default_value_t = 60.0)]
        seconds: f64,
    },
}

fn main() -> Result<()> {
    let root = workspace_root();
    match Cli::parse().command {
        Cmd::Policy { staged } => policy::run(&root, staged),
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
        Cmd::Agility { target_dir } => {
            let target = target_dir
                .or_else(|| std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from))
                .unwrap_or_else(|| root.join("target"));
            agility::run(&root, &target)
        }
        Cmd::Fidelityfx => fidelityfx::run(&root).map(drop),
        Cmd::Build { diag } => build(&root, diag),
        Cmd::Log { path } => {
            runlog::run(&path.unwrap_or_else(|| root.join("logs").join("run.log")))
        }
        Cmd::Compare { old, new, seconds } => {
            let log = |path: Option<PathBuf>, name: &str| path.unwrap_or_else(|| root.join("logs").join(name));
            compare::run(&log(old, "run.prev.log"), &log(new, "run.log"), seconds)
        }
    }
}

/// `cargo xtask build`: the release builds, then the launcher copied to the
/// root (cargo itself only writes into the target folder).
fn build(root: &Path, diag: bool) -> Result<()> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let run = |args: &[&str]| -> Result<()> {
        println!("> cargo {}", args.join(" "));
        let status = Command::new(&cargo)
            .args(args)
            .current_dir(root)
            .status()
            .context("running cargo")?;
        anyhow::ensure!(status.success(), "cargo {} failed", args.join(" "));
        Ok(())
    };
    fidelityfx::run(root)?;
    run(&["build", "--release", "-p", "zip", "-p", "zip-launcher"])?;
    if diag {
        run(&["build", "--profile", "diag", "-p", "zip", "--features", "diagnostics"])?;
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let built = target.join("release").join(exe("zip-launcher"));
    let placed = root.join(exe("zip-launcher"));
    std::fs::copy(&built, &placed).with_context(|| {
        format!(
            "copying {} to {} (is the launcher open? close it and build again)",
            built.display(),
            placed.display()
        )
    })?;
    println!("launcher       {}", placed.display());
    println!("zip            {}", target.join("release").join(exe("zip")).display());
    Ok(())
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .into()
}
