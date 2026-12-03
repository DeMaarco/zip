//! `zip`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

mod agility;
mod cache_check;
mod census;
mod inspect;
mod pso;
#[cfg(all(windows, feature = "diagnostics"))]
mod replay;
mod run;
mod shader;
mod translate;
#[cfg(windows)]
mod warm;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "zip",
    version,
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the configured
    /// game and test-title directories.
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found and show why paths were skipped.
        #[arg(short, long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    ///
    /// ZIP_HOST_WAVE overrides the host wave width, including with --warm.
    /// ZIP_HOST_MAX_WAVE is a compatibility alias. When both values are
    /// valid, ZIP_HOST_WAVE takes precedence. Zero means unknown width.
    /// For ordinary translation, ZIP_HOST_RDNA=1 selects RDNA float settings.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`ZIP_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads (default: every logical core).
        #[arg(long, value_parser = parse_jobs)]
        jobs: Option<usize>,
        /// Warm the run's shader cache: a file of shader hashes (the 16
        /// hex digits a run's log names a shader by, anywhere in a line);
        /// the containers with those hashes are translated into the
        /// cache and nothing else is done. Set `ZIP_HOST_WAVE` and
        /// `ZIP_VIEW_LIMIT` to what the run's log says of the host.
        #[arg(long)]
        warm: Option<PathBuf>,
    },
    /// Translate every shader found (as `translate` finds them) into the
    /// shader cache, so that no run has to: a few minutes, once per version
    /// of the translator. Translations an earlier build of the same version
    /// cached are made again, and those that came out different counted.
    /// In diagnostics builds, ZIP_LOG=debug shows skipped paths.
    Shaders {
        paths: Vec<PathBuf>,
        /// Worker threads (default: every logical core).
        #[arg(long, value_parser = parse_jobs)]
        jobs: Option<usize>,
        /// Also write every shader that does not translate to this file,
        /// one line each: hash, where it was found, why.
        #[arg(long)]
        list: Option<PathBuf>,
    },
    /// Make the host pipelines of every pipeline the title ever created
    /// (runs with `ZIP_PIPELINE_BOOK=1` write them down), so that the
    /// driver's cache on disk has them before a run needs one: once per change
    /// of the translator or the driver. Goes on where it was stopped.
    ///
    /// Pipelines that crash or hang the compiler are listed in `warm-bad.txt`
    /// with the current fingerprint and retried automatically after a driver
    /// or translator change. Set `ZIP_WARM_BAD=0` to ignore `warm-bad.txt`
    /// for this invocation.
    #[cfg(windows)]
    Warm {
        /// Processes at once (default: two thirds of the logical cores).
        #[arg(long, value_parser = parse_jobs)]
        jobs: Option<usize>,
        /// At most this many pipelines.
        #[arg(long)]
        limit: Option<usize>,
        /// Retry pipelines already made or listed in `warm-bad.txt` too.
        #[arg(long)]
        again: bool,
        /// Only the pipelines earlier runs drew with.
        #[arg(long)]
        used: bool,
        /// (What the processes it starts are given.)
        #[arg(long, hide = true)]
        these: Option<String>,
        /// (The last process it starts: the pipelines earlier runs drew
        /// with, stored in the pipeline library the runs load from.)
        #[arg(long, hide = true)]
        store: bool,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory).
        #[arg(long, value_enum, default_value_t = Console::SeriesX)]
        console: Console,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Run a captured frame's GPU work again (diagnostics builds; see
    /// docs/replay.md).
    #[cfg(all(windows, feature = "diagnostics"))]
    Replay(replay::Replay),
    /// Show the resolved configuration and check it.
    Config,
    /// Whether the cache is whole and holds every shader of the game, as
    /// `name=value` lines (the launcher asks before it lets a run start).
    /// Shader entries a run could not read are counted; so are staging
    /// files nobody finished. `warmed` is `yes` once `zip shaders` has been
    /// through the game for this translator, these settings and this card.
    CacheCheck {
        /// The game's folder: `warmed` is `yes` only if `zip shaders` went
        /// through it.
        #[arg(long)]
        game: Option<PathBuf>,
        /// Remove what was found damaged or left over (the shaders removed
        /// are translated again by `zip shaders`).
        #[arg(long)]
        repair: bool,
        /// Read every shader entry, not only those written since the last
        /// check.
        #[arg(long)]
        all: bool,
    },
    /// What the pipeline descriptions saved by `ZIP_DUMP_PSO` are made of
    /// (device methods 0x1c8 and 0x218, which the title goes without), and
    /// whether the translator reads those of 0x218 as compute programs.
    /// Counts, sizes and reasons only: the text can be passed on.
    Pso {
        /// The folder of the dump. Default: `pso-dump` in the cache, where
        /// the launcher has it written.
        dir: Option<PathBuf>,
        /// List instead the shortest 0x218 program whose outcome has this
        /// text in it (the code of the game: not to be passed on). Sixteen
        /// hex digits are taken as the hash a run's log names a shader by.
        #[arg(long)]
        show: Option<String>,
        /// Report only the 0x218 programs whose outcome in the last report
        /// had this text in it (the outcomes are kept beside the dump).
        #[arg(long)]
        only: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

fn parse_jobs(value: &str) -> Result<usize, &'static str> {
    value
        .parse::<NonZeroUsize>()
        .map(NonZeroUsize::get)
        .map_err(|_| "expected a worker count of 1 or more")
}

fn main() -> Result<()> {
    zip_core::logging::init("info");
    // First in the log, so a run's log says which build made it.
    tracing::info!(version = env!("CARGO_PKG_VERSION"), commit = env!("ZIP_COMMIT"), "zip");
    // What the launcher (or whoever started it) asked for, all in one line.
    tracing::info!("run settings: {}", zip_core::logging::settings_line());
    // The audio recorder `run` starts for `ZIP_AUDIO_CAPTURE`.
    #[cfg(all(windows, feature = "diagnostics"))]
    if zip_hle::modules::audio::capture::child() {
        return Ok(());
    }
    let cli = Cli::parse();
    match cli.command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
            warm,
        } => {
            // `ZIP_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            if let Some(n) = std::env::var("ZIP_VIEW_LIMIT").ok().and_then(|v| v.parse().ok()) {
                zip_shader::emit::set_view_heap_limit(n);
            }
            let wave = translate::host_wave::select(
                std::env::var_os("ZIP_HOST_WAVE").as_deref(),
                std::env::var_os("ZIP_HOST_MAX_WAVE").as_deref(),
                |message| eprintln!("{message}"),
            );
            if let Some(file) = warm {
                return translate::warm(paths, &file, jobs, wave);
            }
            translate::run(paths, validate, pipelines, list, jobs, wave)
        }
        Command::Shaders { paths, jobs, list } => translate::precompile(paths, jobs, list),
        #[cfg(windows)]
        Command::Warm { jobs, limit, again, used, these, store } => {
            if these.is_none() {
                configure_amd_driver_cache(true);
            }
            warm::run(jobs, limit, again, used, these, store)
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            title_args,
        } => {
            #[cfg(windows)]
            if execute {
                configure_amd_driver_cache(false);
            }
            zip_hle::runtime::set_title_args(title_args);
            run::run(&exe, unimplemented, strict, execute, console)
        }
        #[cfg(all(windows, feature = "diagnostics"))]
        Command::Replay(options) => replay::run(options),
        Command::Config => show_config(),
        Command::CacheCheck { game, repair, all } => cache_check::run(game, repair, all),
        Command::Pso { dir, show, only } => pso::run(dir, show, only),
    }
}

/// Keeps AMD's D3D12 shader disk cache (`amdxc64.dll` `.parc` archives) inside
/// `<cache_dir>/driver-cache`, isolated from the multi-gigabyte shared
/// `%LOCALAPPDATA%\AMD\DxcCache` that can stall `D3D12CreateDevice` for 25+ s.
///
/// `warm` and `run` MUST share this folder: AMD's `ID3D12PipelineLibrary`
/// stores only cache keys, while the compiled RDNA ISA lives in
/// `AMD_SHADER_DISK_CACHE_PATH`. An explicit user value is respected.
/// Ported from the Vesper v0.9.0 runtime (GPL-3.0-or-later).
#[cfg(windows)]
fn configure_amd_driver_cache(is_warm: bool) {
    if std::env::var_os("AMD_SHADER_DISK_CACHE_PATH").is_some() {
        return;
    }
    let persistent = zip_core::Config::load()
        .ok()
        .and_then(|cfg| cfg.cache_subdir("driver-cache").ok())
        .unwrap_or_else(|| {
            let d = std::env::temp_dir().join("zip-amd-driver-cache");
            let _ = std::fs::create_dir_all(&d);
            d
        });
    // SAFETY: called on the main thread before any worker threads or D3D12
    // DLLs are initialized.
    unsafe { std::env::set_var("AMD_SHADER_DISK_CACHE_PATH", &persistent) };
    tracing::info!(
        dir = %persistent.display(),
        mode = if is_warm { "warm" } else { "run" },
        "AMD shader disk cache isolated (AMD_SHADER_DISK_CACHE_PATH)"
    );
}

fn show_config() -> Result<()> {
    let cfg = zip_core::Config::load()?;
    let status = |p: &Option<PathBuf>| match p {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    println!(
        "config file : {}",
        cfg.source
            .as_ref()
            .map_or("(none)".into(), |p| p.display().to_string())
    );
    println!("game_dir    : {}", status(&cfg.game_dir));
    match &cfg.fidelityfx_dir {
        Some(dir) if dir.join(zip_core::config::FIDELITYFX_DLL).is_file() => {
            println!("fidelityfx  : {}", dir.display())
        }
        Some(dir) => println!(
            "fidelityfx  : {}  (no {} there: FSR 4K will not start)",
            dir.display(),
            zip_core::config::FIDELITYFX_DLL
        ),
        None => println!("fidelityfx  : (not set; FSR 4K needs it: `cargo xtask fidelityfx`)"),
    }
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    let dll = agility::runtime_dir().map(|d| d.join("D3D12Core.dll"));
    match dll {
        Some(dll) if cfg!(agility_runtime) && dll.exists() => println!(
            "d3d12 sdk   : {} (version {})",
            dll.display(),
            agility::D3D12SDKVersion
        ),
        Some(dll) if cfg!(agility_runtime) => println!(
            "d3d12 sdk   : named but missing ({}): device creation fails; run `cargo xtask agility`",
            dll.display()
        ),
        _ => println!(
            "d3d12 sdk   : not built in, the in-box runtime is used (needed on Windows 10: `cargo xtask agility`, then build again)"
        ),
    }
    for t in &cfg.test_titles {
        println!("test_title  : {}", status(&Some(t.clone())));
    }
    check_policy(
        cfg.game_dir
            .iter()
            .chain(&cfg.test_titles)
            .chain([&cfg.cache_dir, &cfg.data_dir]),
    )
}

/// Each path that breaks the repository rule, on stderr; an error (so a
/// non-zero exit) when there is one, as the commands that use them stop.
fn check_policy<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Result<()> {
    let mut violations = 0;
    for p in paths {
        if let Err(e) = zip_core::ensure_outside_repo(p) {
            eprintln!("POLICY VIOLATION: {e}");
            violations += 1;
        }
    }
    anyhow::ensure!(violations == 0, "{violations} policy violation(s)");
    Ok(())
}

/// Paths given on the command line, or the configured game + test titles.
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let cfg = zip_core::Config::load()?;
    let all: Vec<PathBuf> = cfg.game_dir.into_iter().chain(cfg.test_titles).collect();
    anyhow::ensure!(
        !all.is_empty(),
        "no paths given and none configured (see zip.example.toml)"
    );
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_check_fails_on_a_path_inside_the_repo() {
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path().to_path_buf();
        let inside = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("cache");
        assert!(check_policy([&outside]).is_ok());
        let err = check_policy([&outside, &inside, &inside]).unwrap_err();
        assert_eq!(err.to_string(), "2 policy violation(s)");
    }
}
