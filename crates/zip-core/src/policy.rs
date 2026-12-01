//! Rule #1, enforced at runtime: game-derived data never lands in the repo,
//! except in its git-ignored [`CACHE_FOLDER`].
//!
//! Everything Zip produces from the user's files (converted assets,
//! prepared images, shader caches, crash dumps) is as much "from the game"
//! as the files themselves. Every tool that writes such output must call
//! [`ensure_outside_repo`] on the destination first. The static half of the
//! rule is `cargo xtask policy`, which checks what git tracks.

use std::path::{Component, Path, PathBuf};

/// Marker file at the root of the source tree.
pub const ROOT_MARKER: &str = ".zip-root";

/// The source tree this binary was compiled from.
fn compiled_workspace_root() -> PathBuf {
    // crates/zip-core -> workspace root
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error(
        "refusing to use {path} for game-derived data: it is inside the Zip source tree \
         ({root}). Keep game files, caches and outputs outside the repository \
         (see docs/asset-policy.md)"
    )]
    InsideRepo { path: PathBuf, root: PathBuf },
    #[error("cannot resolve {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// The one folder of a source tree that may hold game-derived data: the
/// cache (translated shaders, pipelines, prepared images), by the owner's
/// decision (2026-12-01). It is git-ignored (`/cache/`), and `cargo xtask
/// policy` refuses its files (`.bin` and the like are not on the allowlist).
pub const CACHE_FOLDER: &str = "cache";

/// Returns `Ok` only if `path` is outside every Zip source tree, or inside
/// a tree's [`CACHE_FOLDER`].
///
/// `path` does not have to exist yet. Two checks are made:
/// 1. it is not below the source tree this binary was built from;
/// 2. none of its ancestors contains the [`ROOT_MARKER`] file (catches
///    other clones/copies of the repository).
pub fn ensure_outside_repo(path: &Path) -> Result<(), PolicyError> {
    let resolved = resolve(path)?;
    let in_cache = |root: &Path| resolved.starts_with(root.join(CACHE_FOLDER));

    if let Ok(root) = std::fs::canonicalize(compiled_workspace_root())
        && root.join(ROOT_MARKER).is_file()
        && resolved.starts_with(&root)
        && !in_cache(&root)
    {
        return Err(PolicyError::InsideRepo {
            path: path.to_path_buf(),
            root,
        });
    }

    for ancestor in resolved.ancestors() {
        if ancestor.join(ROOT_MARKER).is_file() && !in_cache(ancestor) {
            return Err(PolicyError::InsideRepo {
                path: path.to_path_buf(),
                root: ancestor.to_path_buf(),
            });
        }
    }
    Ok(())
}

/// The source tree Zip runs from, found from where things are now, never
/// from a path fixed at build time, so a checkout anywhere (another drive,
/// another PC) is its own: the first ancestor of the running executable
/// with the [`ROOT_MARKER`] (`target\release\zip.exe` in a checkout), else
/// of the working directory (`cargo run` with a target folder elsewhere);
/// `None` if neither is inside a source tree.
pub fn project_root() -> Option<PathBuf> {
    let tree_of = |start: PathBuf| {
        let start = std::fs::canonicalize(start).ok()?;
        start
            .ancestors()
            .find(|a| a.join(ROOT_MARKER).is_file())
            .map(Path::to_path_buf)
    };
    std::env::current_exe()
        .ok()
        .and_then(tree_of)
        .or_else(|| std::env::current_dir().ok().and_then(tree_of))
        .map(without_verbatim_prefix)
}

/// `C:\…` for the `\\?\C:\…` that canonicalizing gives on Windows (what is
/// printed, and what DLL loading is handed); other paths unchanged.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// The project's `logs` folder: where crash reports go when no run log is
/// named (`ZIP_LOG_FILE`). It is git-ignored (`/logs/`), and `cargo xtask
/// policy` refuses a tracked `.log` (not on its allowlist): the reports
/// carry the title's debug output.
pub fn project_logs_dir() -> Option<PathBuf> {
    Some(project_root()?.join("logs"))
}

/// The project's [`CACHE_FOLDER`]: the default cache folder.
pub fn project_cache_dir() -> Option<PathBuf> {
    Some(project_root()?.join(CACHE_FOLDER))
}

/// The project's `fidelityfx` folder, if it has AMD's PC FSR upscaler
/// (`cargo xtask fidelityfx`): the default FidelityFX folder.
pub fn project_fidelityfx_dir() -> Option<PathBuf> {
    let dir = project_root()?.join("fidelityfx");
    dir.join(crate::config::FIDELITYFX_DLL).is_file().then_some(dir)
}

/// Canonicalizes the longest existing prefix of `path` and re-appends the
/// rest, so that paths which do not exist yet can still be compared.
fn resolve(path: &Path) -> Result<PathBuf, PolicyError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| PolicyError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .join(path)
    };

    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(canon) => {
                let mut out = canon;
                for component in rest.iter().rev() {
                    out.push(component);
                }
                return Ok(normalize(&out));
            }
            Err(source) => match (existing.parent(), existing.file_name()) {
                (Some(parent), Some(name)) => {
                    rest.push(name.to_os_string());
                    existing = parent;
                }
                // `file_name()` is None for a trailing `..`; keep it so `normalize` resolves it.
                (Some(parent), None) if existing.ends_with("..") => {
                    rest.push("..".into());
                    existing = parent;
                }
                _ => {
                    return Err(PolicyError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            },
        }
    }
}

/// Removes `.` and resolves `..` lexically (only used on the non-existing tail).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_projects_cache_folder_alone_may_hold_derived_data() {
        let root = compiled_workspace_root();
        assert!(ensure_outside_repo(&root.join(CACHE_FOLDER).join("shaders")).is_ok());
        assert!(ensure_outside_repo(&root.join(CACHE_FOLDER)).is_ok());
        for elsewhere in [
            root.join("cachex"),
            root.join(CACHE_FOLDER).join("..").join("assets"),
            root.join("crates").join(CACHE_FOLDER),
        ] {
            assert!(
                matches!(ensure_outside_repo(&elsewhere), Err(PolicyError::InsideRepo { .. })),
                "{}",
                elsewhere.display()
            );
        }
        let root = without_verbatim_prefix(std::fs::canonicalize(root).unwrap());
        assert_eq!(project_cache_dir(), Some(root.join(CACHE_FOLDER)));
    }

    #[test]
    fn rejects_paths_inside_this_repo() {
        let inside = compiled_workspace_root().join("assets").join("textures");
        assert!(matches!(
            ensure_outside_repo(&inside),
            Err(PolicyError::InsideRepo { .. })
        ));
        let sneaky = std::env::temp_dir().join("..").join("x"); // sanity: no panic
        let _ = ensure_outside_repo(&sneaky);
    }

    #[test]
    fn verbatim_drive_paths_lose_their_prefix() {
        assert_eq!(
            without_verbatim_prefix(PathBuf::from(r"\\?\C:\zip")),
            PathBuf::from(r"C:\zip")
        );
        let unc = PathBuf::from(r"\\?\UNC\server\share");
        assert_eq!(without_verbatim_prefix(unc.clone()), unc);
    }

    #[test]
    fn the_logs_folder_is_in_this_source_tree() {
        let root = without_verbatim_prefix(std::fs::canonicalize(compiled_workspace_root()).unwrap());
        assert_eq!(project_root(), Some(root.clone()));
        assert_eq!(project_logs_dir(), Some(root.join("logs")));
    }

    #[test]
    fn the_fidelityfx_folder_counts_only_with_the_upscaler() {
        let root = without_verbatim_prefix(std::fs::canonicalize(compiled_workspace_root()).unwrap());
        let dir = root.join("fidelityfx");
        let expected = dir.join(crate::config::FIDELITYFX_DLL).is_file().then_some(dir);
        assert_eq!(project_fidelityfx_dir(), expected);
    }

    #[test]
    fn rejects_dotdot_escapes_back_into_repo() {
        let root = compiled_workspace_root();
        let path = root
            .join("crates")
            .join("..")
            .join("not-yet-created")
            .join("out");
        assert!(ensure_outside_repo(&path).is_err());
    }

    #[test]
    fn rejects_other_clones_via_marker() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(ROOT_MARKER), "").unwrap();
        assert!(ensure_outside_repo(&tmp.path().join("assets")).is_err());
        // (Any clone's own cache folder is allowed, as this one's is.)
        assert!(ensure_outside_repo(&tmp.path().join(CACHE_FOLDER).join("shaders")).is_ok());
    }

    #[test]
    fn accepts_unrelated_directories() {
        let tmp = tempfile::tempdir().unwrap();
        ensure_outside_repo(&tmp.path().join("does").join("not").join("exist")).unwrap();
    }

    #[test]
    fn resolves_dot_dot_in_a_path_that_does_not_exist_yet() {
        let base = std::env::temp_dir().join("zip-policy-no-such");
        let path = base.join("a").join("..").join("b");
        let resolved = resolve(&path).expect("a `..` in the missing tail must resolve lexically");
        assert_eq!(resolved, resolve(&base.join("b")).unwrap());
    }
}
