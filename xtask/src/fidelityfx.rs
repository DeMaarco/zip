//! `cargo xtask fidelityfx`: AMD's PC FSR upscaler in `<root>/fidelityfx/`.
//!
//! `amd_fidelityfx_upscaler_dx12.dll` (FSR 4.1.2, 3.1.6 and 2.3.4) is what
//! `ZIP_FSR_4K` runs the title's upscaler on (`zip-hle`'s `fidelityfx`
//! module). It is AMD's signed build from the FSR SDK's repository, at a
//! pinned tag, checked against the git blob hash AMD's tree gives for it.
//! The file is kept in the repository by the owner's decision (2026-12-01;
//! the asset policy's exception): this command fetches it again where it is
//! missing or not that build, and is run by `cargo xtask build`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

/// The FSR SDK release (AMD's tag).
pub const VERSION: &str = "v2.4.0";
/// The file in AMD's repository.
const SOURCE: &str = "Kits/FidelityFX/signedbin/amd_fidelityfx_upscaler_dx12.dll";
/// Its name here.
pub const DLL: &str = "amd_fidelityfx_upscaler_dx12.dll";
/// Its git blob hash in AMD's tree at [`VERSION`].
const BLOB: &str = "6d01d9f52c412fc336350f04e948eb1bee196a38";
/// Its size in bytes.
const SIZE: u64 = 57_664_272;

/// Where it is kept: `<root>/fidelityfx/`.
pub fn dir(root: &Path) -> PathBuf {
    root.join("fidelityfx")
}

/// Makes sure `<root>/fidelityfx/` has the pinned build, downloading it if
/// not; returns its path.
pub fn run(root: &Path) -> Result<PathBuf> {
    let dir = dir(root);
    let file = dir.join(DLL);
    if is_pinned(&file)? {
        println!("FidelityFX {VERSION}: {} (up to date)", file.display());
        return Ok(file);
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let url = format!(
        "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/{VERSION}/{SOURCE}"
    );
    let partial = file.with_extension("partial");
    println!("downloading {url} ({} MB)", SIZE / 1_000_000);
    // curl ships with Windows 10 (1803) and later.
    let status = Command::new("curl")
        .args(["--fail", "--location", "--silent", "--show-error"])
        .args(["--retry", "3", "--output"])
        .arg(&partial)
        .arg(&url)
        .status()
        .context("running curl")?;
    ensure!(status.success(), "curl could not download {url}");
    if !is_pinned(&partial)? {
        let _ = std::fs::remove_file(&partial);
        bail!("{url}: not the build pinned for {VERSION} (git blob {BLOB}, {SIZE} bytes)");
    }
    std::fs::rename(&partial, &file)
        .with_context(|| format!("moving the download to {}", file.display()))?;
    println!("FidelityFX {VERSION}: {}", file.display());
    Ok(file)
}

/// Whether `file` is there and is the pinned build (size, then git's blob
/// hash of its bytes as they are, with no filters).
fn is_pinned(file: &Path) -> Result<bool> {
    match std::fs::metadata(file) {
        Ok(meta) if meta.len() == SIZE => {}
        _ => return Ok(false),
    }
    let out = Command::new("git")
        .args(["hash-object", "--no-filters"])
        .arg(file)
        .output()
        .context("running git hash-object")?;
    ensure!(out.status.success(), "git hash-object failed on {}", file.display());
    Ok(String::from_utf8_lossy(&out.stdout).trim() == BLOB)
}
