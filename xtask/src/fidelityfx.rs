//! `cargo xtask fidelityfx`: AMD's PC FidelityFX DLLs in `<root>/fidelityfx/`.
//!
//! - `amd_fidelityfx_upscaler_dx12.dll` (FSR 4.1.2, 3.1.6 and 2.3.4): what
//!   `ZIP_FSR_4K` and `ZIP_FSR_PC` run the title's upscaler on (`zip-hle`'s
//!   `fidelityfx` module).
//! - `amd_fidelityfx_framegeneration_dx12.dll` (FSR 3 and 4.0.2 frame
//!   generation): what `ZIP_FIDELITYFX_FRAMEGEN` inserts frames with
//!   (`zip-gpu`'s `framegen`).
//!
//! They are AMD's signed builds from the FSR SDK's repository, at a pinned
//! tag, each checked against the git blob hash AMD's tree gives for it.
//! They are kept in the repository by the owner's decision (2026-12-01; the
//! asset policy's exceptions): this command fetches one again where it is
//! missing or not that build, and is run by `cargo xtask build`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

/// The FSR SDK release (AMD's tag).
const VERSION: &str = "v2.4.0";
/// Where AMD's repository keeps the signed DLLs.
const SOURCE_DIR: &str = "Kits/FidelityFX/signedbin";

/// A DLL of AMD's: its name, git blob hash in AMD's tree at [`VERSION`],
/// and size in bytes.
struct Dll {
    name: &'static str,
    blob: &'static str,
    size: u64,
}

const DLLS: [Dll; 2] = [
    Dll {
        name: "amd_fidelityfx_upscaler_dx12.dll",
        blob: "6d01d9f52c412fc336350f04e948eb1bee196a38",
        size: 57_664_272,
    },
    Dll {
        name: "amd_fidelityfx_framegeneration_dx12.dll",
        blob: "445674331676665f18b5acd1b3c8621629cb0e75",
        size: 29_679_376,
    },
];

/// Where they are kept: `<root>/fidelityfx/`.
fn dir(root: &Path) -> PathBuf {
    root.join("fidelityfx")
}

/// Makes sure `<root>/fidelityfx/` has the pinned builds, downloading those
/// it does not; returns their paths.
pub fn run(root: &Path) -> Result<Vec<PathBuf>> {
    let dir = dir(root);
    DLLS.iter().map(|dll| fetch(&dir, dll)).collect()
}

fn fetch(dir: &Path, dll: &Dll) -> Result<PathBuf> {
    let file = dir.join(dll.name);
    if is_pinned(&file, dll)? {
        println!("FidelityFX {VERSION}: {} (up to date)", file.display());
        return Ok(file);
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let url = format!(
        "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/{VERSION}/{SOURCE_DIR}/{}",
        dll.name
    );
    let partial = file.with_extension("partial");
    println!("downloading {url} ({} MB)", dll.size / 1_000_000);
    // curl ships with Windows 10 (1803) and later.
    let status = Command::new("curl")
        .args(["--fail", "--location", "--silent", "--show-error"])
        .args(["--retry", "3", "--output"])
        .arg(&partial)
        .arg(&url)
        .status()
        .context("running curl")?;
    ensure!(status.success(), "curl could not download {url}");
    if !is_pinned(&partial, dll)? {
        let _ = std::fs::remove_file(&partial);
        bail!(
            "{url}: not the build pinned for {VERSION} (git blob {}, {} bytes)",
            dll.blob,
            dll.size
        );
    }
    std::fs::rename(&partial, &file)
        .with_context(|| format!("moving the download to {}", file.display()))?;
    println!("FidelityFX {VERSION}: {}", file.display());
    Ok(file)
}

/// Whether `file` is there and is `dll`'s pinned build (size, then git's
/// blob hash of its bytes as they are, with no filters).
fn is_pinned(file: &Path, dll: &Dll) -> Result<bool> {
    match std::fs::metadata(file) {
        Ok(meta) if meta.len() == dll.size => {}
        _ => return Ok(false),
    }
    let out = Command::new("git")
        .args(["hash-object", "--no-filters"])
        .arg(file)
        .output()
        .context("running git hash-object")?;
    ensure!(out.status.success(), "git hash-object failed on {}", file.display());
    Ok(String::from_utf8_lossy(&out.stdout).trim() == dll.blob)
}
