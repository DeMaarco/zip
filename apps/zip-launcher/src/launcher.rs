//! The launcher's options and what it does with them: which `zip.exe`,
//! the run's arguments and variables, the shader cache's check, the
//! clearing of the cache. The window (`ui/`) only shows this state and
//! asks for changes through the commands in `main.rs`.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::send_log;

/// The marker file at the root of the source tree.
const ROOT_MARKER: &str = ".zip-root";
/// Where the options are kept, beside the launcher in the project root.
const SETTINGS_FILE: &str = "zip-launcher.toml";
/// The PC upscaler FSR needs, in the project's `fidelityfx` folder.
const FIDELITYFX_DLL: &str = "amd_fidelityfx_upscaler_dx12.dll";
/// The PC frame generation Frame Generation needs, in the same folder.
const FRAMEGEN_DLL: &str = "amd_fidelityfx_framegeneration_dx12.dll";
/// The output sizes the title has a display mode for
/// (`zip_loader::resolution::MODES`).
const MODES: [&str; 5] = ["1280x720", "1664x936", "1920x1080", "2560x1440", "3840x2160"];
/// The variables the launcher sets; the ones it leaves unset are removed,
/// so that one left in the environment does not change the run
/// (`ZIP_FIDELITYFX_DIR` always: `zip` then uses the project's folder).
const MANAGED_VARS: [&str; 27] = [
    "ZIP_PIPELINE_BOOK",
    "ZIP_LOG_SHARED",
    "ZIP_OUTPUT",
    "ZIP_FSR_4K",
    "ZIP_FSR_PC",
    "ZIP_UPSCALER",
    "ZIP_FFX_SCALE",
    "ZIP_FIDELITYFX_FRAMEGEN",
    "ZIP_FSR_VERSION",
    "ZIP_FIDELITYFX_DIR",
    "ZIP_LOG_FILE",
    "ZIP_LOG",
    "ZIP_PANEL",
    "ZIP_AMBIENT",
    "ZIP_AMBIENT_AIR",
    "ZIP_AMBIENT_REFLECT",
    "ZIP_BVH_BUILDER",
    "ZIP_COMPUTE_PARTS",
    "ZIP_DROP_LOG",
    "ZIP_DUMP_PSO",
    "ZIP_WC_NO_BACK",
    "ZIP_WINDOW_MODE",
    "ZIP_KBM_PC",
    "ZIP_MOUSE_SENS",
    "ZIP_MOUSE_INVERT_Y",
    "ZIP_FRAME_INTERVAL_MS",
    "ZIP_INPLACE_PROBE",
];
/// `zip`'s mouse-look sensitivity when `ZIP_MOUSE_SENS` is unset
/// (`zip_hle`'s `gameinput::mouse_sens`); the launcher sends it only when
/// it differs.
const MOUSE_SENS_DEFAULT: f32 = 2.0;
/// The most the sensitivity goes to in the window.
const MOUSE_SENS_MAX: f32 = 10.0;
/// The most the ambient bounds go to in the window (multiples of the light
/// around; 0: the title's own).
const AMBIENT_BOUND_MAX: f32 = 8.0;
/// The render scales FidelityFX is given at any output (`ZIP_FFX_SCALE`):
/// Quality is its Series S constant (on Series X it multiplies by 1.0),
/// Balanced is AMD's 1/1.7. Not Performance's 0.5: through this path, at
/// 0.5 on Series S, FidelityFX's jitter phase count came back 0 and the
/// title divided by it (run res-6); `zip` takes 0.5 to 1.0 only, so not
/// Ultra Performance's 1/3 either.
const FFX_QUALITY_SCALE: &str = "0.6666667";
const FFX_BALANCED_SCALE: &str = "0.5882353";
/// The output the 4K presets (`ZIP_FSR_4K`, Series X) are made for: there
/// Performance works too.
const FSR_4K_OUTPUT: &str = "3840x2160";
/// The combinations of FSR tried in a run: the 4K presets on Series X, and
/// Quality at 1080p on Series S (the title's own FidelityFX scale).
const FSR_TRIED_SERIES_S_OUTPUT: &str = "1920x1080";

/// FSR's quality level: how much smaller than the output it renders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FsrQuality {
    /// 1/1.5.
    #[default]
    Quality,
    /// 1/1.7.
    Balanced,
    /// 1/2: only through the 4K presets.
    Performance,
    /// 1/3: not in `zip` yet (neither its 4K presets nor `ZIP_FFX_SCALE`).
    UltraPerformance,
}

impl FsrQuality {
    const ALL: [Self; 4] = [Self::Quality, Self::Balanced, Self::Performance, Self::UltraPerformance];

    /// `ZIP_FSR_4K`'s value for it; `None`: no 4K preset.
    fn preset_4k(self) -> Option<&'static str> {
        match self {
            Self::Quality => Some("quality"),
            Self::Balanced => Some("balanced"),
            Self::Performance => Some("performance"),
            Self::UltraPerformance => None,
        }
    }

    /// `ZIP_FFX_SCALE`'s value for it at any output; `None`: not safe there.
    fn ffx_scale(self) -> Option<&'static str> {
        match self {
            Self::Quality => Some(FFX_QUALITY_SCALE),
            Self::Balanced => Some(FFX_BALANCED_SCALE),
            Self::Performance | Self::UltraPerformance => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Quality => "Calidad (67 %)",
            Self::Balanced => "Equilibrado (59 %)",
            Self::Performance => "Rendimiento (50 %)",
            Self::UltraPerformance => "Ultra rendimiento (33 %)",
        }
    }

    /// Why it cannot be picked, if so.
    fn unavailable(self, at_4k_on_series_x: bool) -> Option<&'static str> {
        match self {
            Self::Quality | Self::Balanced => None,
            Self::Performance if at_4k_on_series_x => None,
            Self::Performance => Some(
                "Solo a 3840x2160 en modo Series X: con otra salida la escala 0.5 cerró el juego.",
            ),
            Self::UltraPerformance => Some("zip todavía no admite la escala 1/3."),
        }
    }
}

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Console {
    #[default]
    SeriesX,
    SeriesS,
}

impl Console {
    const ALL: [Self; 2] = [Self::SeriesX, Self::SeriesS];

    fn arg(self) -> &'static str {
        match self {
            Self::SeriesX => "series-x",
            Self::SeriesS => "series-s",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::SeriesX => "Xbox Series X",
            Self::SeriesS => "Xbox Series S",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Unimplemented {
    #[default]
    Trap,
    Zero,
}

impl Unimplemented {
    const ALL: [Self; 2] = [Self::Trap, Self::Zero];

    fn arg(self) -> &'static str {
        match self {
            Self::Trap => "trap",
            Self::Zero => "zero",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Trap => "Detener (trap)",
            Self::Zero => "Devolver 0 (zero)",
        }
    }
}

/// Which PC upscaler serves the title's FidelityFX, if any. The title asks
/// for its FSR 3.1 whatever its menu says; `zip` serves it with FSR 4.1.2
/// wherever the card's driver offers it, else with the newest 3.1 it has
/// (`zip_hle`'s `fidelityfx::choose`), or 3.1 when asked
/// (`ZIP_FSR_VERSION=3`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FsrVersion {
    /// No PC upscaler: the title's own.
    #[default]
    Off,
    /// 4.1.2 where offered, else 3.1 (`ZIP_FSR_VERSION` unset).
    Fsr4,
    /// 3.1 even where 4 is offered: the one every D3D12 card has, and no
    /// machine learning.
    Fsr3,
}

impl FsrVersion {
    const ALL: [Self; 3] = [Self::Off, Self::Fsr4, Self::Fsr3];

    fn on(self) -> bool {
        self != Self::Off
    }

    /// `ZIP_FSR_VERSION`'s value; `None`: unset.
    fn value(self) -> Option<&'static str> {
        match self {
            Self::Off | Self::Fsr4 => None,
            Self::Fsr3 => Some("3"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "No usar",
            Self::Fsr4 => "FSR 4 (si la tarjeta no lo admite, FSR 3.1)",
            Self::Fsr3 => "FSR 3.1",
        }
    }
}

/// Which AMD frame generation goes on the upscaled frames
/// (`ZIP_FIDELITYFX_FRAMEGEN`); it needs FSR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FrameGenVersion {
    /// Mode 1: FSR 3 frame generation (analytical).
    #[default]
    Fsr3,
    /// Mode 4: FSR 4.0.2 (ML) with the title's camera; where the driver
    /// does not offer it for the card, `zip` falls back to FSR 3.
    Fsr4,
}

impl FrameGenVersion {
    const ALL: [Self; 2] = [Self::Fsr3, Self::Fsr4];

    /// `ZIP_FIDELITYFX_FRAMEGEN`'s value.
    fn value(self) -> &'static str {
        match self {
            Self::Fsr3 => "1",
            Self::Fsr4 => "4",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Fsr3 => "FSR 3",
            Self::Fsr4 => "FSR 4 (ML, experimental; si la tarjeta no lo admite, FSR 3)",
        }
    }
}

/// A `zip-launcher.toml` from before the separate FSR choices (one `fsr`
/// option that fixed the output: off, `1080p` with `fsr_mode`, or a 4K
/// preset; `fsr_version` auto or 3; `frame_gen` off, 3 or 4) in the new
/// keys, so the choices made then are kept.
fn migrate_settings(table: &mut toml::Table) {
    let text = |table: &toml::Table, key: &str| table.get(key).and_then(|v| v.as_str()).map(str::to_owned);
    if let Some(old) = text(table, "frame_gen") {
        table.insert("frame_gen".into(), toml::Value::Boolean(old != "off"));
        if old == "fsr3" || old == "fsr4" {
            table.insert("frame_gen_version".into(), toml::Value::String(old));
        }
    }
    if text(table, "fsr_version").as_deref() == Some("auto") {
        table.insert("fsr_version".into(), toml::Value::String("fsr4".into()));
    }
    let Some(old) = text(table, "fsr") else {
        return;
    };
    let mode = text(table, "fsr_mode");
    table.remove("fsr");
    table.remove("fsr_mode");
    let (output, quality) = match old.as_str() {
        "1080p" => ("1920x1080", mode.unwrap_or_else(|| "balanced".into())),
        "quality" | "balanced" | "performance" => (FSR_4K_OUTPUT, old.clone()),
        _ => {
            table.insert("fsr_version".into(), toml::Value::String("off".into()));
            return;
        }
    };
    if !table.contains_key("fsr_version") {
        table.insert("fsr_version".into(), toml::Value::String("fsr4".into()));
    }
    table.insert("output".into(), toml::Value::String(output.into()));
    table.insert("fsr_quality".into(), toml::Value::String(quality));
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum LogLevel {
    Warn,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
    const ALL: [Self; 3] = [Self::Warn, Self::Info, Self::Debug];

    fn value(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Warn => "Solo avisos (warn)",
            Self::Info => "Normal (info)",
            Self::Debug => "Detallado (debug, compilación diag)",
        }
    }
}

/// The frame cap (`ZIP_FRAME_INTERVAL_MS`): our frame clock ticks at that
/// interval, and `zip run` gives the title the matching rate in place of
/// its setting's 30 (`zip_loader::frame_rate`, which patches the title's
/// reads of that setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FrameCap {
    /// The title's own (`ZIP_FRAME_INTERVAL_MS` unset).
    #[default]
    Game,
    Fps30,
    Fps40,
    Fps60,
    /// 0: no wait, and the title's own "no limit".
    Uncapped,
}

impl FrameCap {
    const ALL: [Self; 5] = [Self::Game, Self::Fps30, Self::Fps40, Self::Fps60, Self::Uncapped];

    /// `ZIP_FRAME_INTERVAL_MS`'s value; `None`: unset.
    fn value(self) -> Option<&'static str> {
        match self {
            Self::Game => None,
            Self::Fps30 => Some("33.333"),
            Self::Fps40 => Some("25"),
            Self::Fps60 => Some("16.667"),
            Self::Uncapped => Some("0"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Game => "La del juego",
            Self::Fps30 => "30 fps",
            Self::Fps40 => "40 fps",
            Self::Fps60 => "60 fps",
            Self::Uncapped => "Sin límite",
        }
    }
}

/// A number for `zip`: two decimals at most, `None` for less than 0.005 or
/// a value that is not a number.
fn bound(value: f32) -> Option<String> {
    if !(value.is_finite() && value >= 0.005) {
        return None;
    }
    let text = format!("{value:.2}");
    Some(text.trim_end_matches('0').trim_end_matches('.').to_owned())
}

/// `ZIP_MOUSE_SENS`'s value: two decimals at most, `None` for `zip`'s own
/// default or a value that is not a positive number.
fn mouse_sens(value: f32) -> Option<String> {
    bound(value).filter(|text| *text != bound(MOUSE_SENS_DEFAULT).unwrap_or_default())
}

/// The options, as kept in `zip-launcher.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The title's executable.
    game_exe: String,
    console: Console,
    unimplemented: Unimplemented,
    /// `--execute`: start the title (else stop after binding it).
    execute: bool,
    /// `ZIP_OUTPUT`, one of [`MODES`]; empty: the title's own setting.
    /// With FSR too (3840x2160 on Series X: its 4K presets).
    output: String,
    /// The PC upscaler; off: the title's own.
    fsr_version: FsrVersion,
    /// FSR's quality level, with FSR only.
    fsr_quality: FsrQuality,
    /// Frame generation, with FSR only.
    frame_gen: bool,
    frame_gen_version: FrameGenVersion,
    /// `ZIP_LOG_FILE=<root>\logs\run.log` (crash reports then go to
    /// `logs\run-crashes.log`); the log of the run before is kept
    /// ([`keep_last_log`]).
    run_log: bool,
    /// The run's log is sent to the project when the run ends
    /// ([`send_log`]): only for who asked for it here.
    send_logs: bool,
    /// This installation's random number, sent with a log; made at the
    /// first run that sends one.
    install_id: String,
    log_level: LogLevel,
    /// `ZIP_PANEL=1`: the F3 stats panel shown from the start (F3 then goes
    /// through its detailed view, its compact one and none).
    stats_panel: bool,
    /// `ZIP_BVH_BUILDER=1`: the title's ray-tracing structure builder runs
    /// (`zip_gpu::pipeline::builder_runs`), so its rays find something.
    /// `ZIP_AMBIENT=1`: the stand-in for the indirect light the title traces
    /// rays for (without the ray-tracing builder they find nothing).
    ambient: bool,
    /// `ZIP_AMBIENT_AIR`: the most the air scatters, as a multiple of the
    /// light around; 0: the title's. Only with `ambient`.
    ambient_air: f32,
    /// `ZIP_AMBIENT_REFLECT`: the most a missed reflection ray brings, as a
    /// multiple of the light around; 0: the title's sky. Only with `ambient`.
    ambient_reflect: f32,
    /// Experimental: off unless asked for.
    ray_tracing: bool,
    /// `ZIP_COMPUTE_PARTS=1`: the compute pipelines the title makes with
    /// console device method 0x218 are made (`zip_gpu`'s
    /// `device::create_compute_parts`); without it the title goes without
    /// them. Experimental: about four in ten of their programs do not
    /// translate yet, and the picture may come out broken or black.
    compute_parts: bool,
    /// `ZIP_DROP_LOG=1`: the frame-rate lines also say why draws and
    /// dispatches were dropped (the ray-tracing builder's, when off, too).
    drop_log: bool,
    /// `ZIP_INPLACE_PROBE=1`: at the start, whether the card opens title
    /// memory as its own without a copy (`zip_gpu::inplace::probe`), and at
    /// 30 and 150 seconds the census of which title memory could be opened.
    /// Lines `in place` of the run log.
    inplace_probe: bool,
    /// `ZIP_DUMP_PSO=<root>\cache\pso-dump`: each distinct description the
    /// title hands device methods 0x1c8 and 0x218 saved as a file.
    pso_dump: bool,
    /// `ZIP_WINDOW_MODE=borderless`: the title's window covers its monitor
    /// without a frame from the start (F11 / Alt+Enter still switch).
    borderless: bool,
    /// `ZIP_KBM_PC=1`: the PC keyboard and mouse layout for the stand-in pad.
    kbm_pc: bool,
    /// `ZIP_MOUSE_SENS`, only with `kbm_pc` and when not `zip`'s default.
    mouse_sens: f32,
    /// `ZIP_MOUSE_INVERT_Y=1`, only with `kbm_pc`.
    mouse_invert_y: bool,
    /// `ZIP_FRAME_INTERVAL_MS`.
    frame_cap: FrameCap,
    /// Arguments for the title (after `--`), separated by spaces.
    title_args: String,
    /// The `zip.exe` chosen of those found; empty: the first.
    zip_exe: String,
    /// The game's shaders the last preload put in the cache: the end of the
    /// loading screen's bar the next time (0: not known yet).
    shader_count: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_exe: String::new(),
            console: Console::default(),
            unimplemented: Unimplemented::default(),
            execute: true,
            output: String::new(),
            fsr_version: FsrVersion::default(),
            fsr_quality: FsrQuality::default(),
            frame_gen: false,
            frame_gen_version: FrameGenVersion::default(),
            run_log: true,
            send_logs: false,
            install_id: String::new(),
            log_level: LogLevel::default(),
            stats_panel: true,
            ambient: false,
            ambient_air: 0.0,
            ambient_reflect: 0.0,
            ray_tracing: false,
            compute_parts: false,
            drop_log: false,
            inplace_probe: false,
            pso_dump: false,
            borderless: false,
            kbm_pc: false,
            mouse_sens: MOUSE_SENS_DEFAULT,
            mouse_invert_y: false,
            frame_cap: FrameCap::default(),
            title_args: String::new(),
            zip_exe: String::new(),
            shader_count: 0,
        }
    }
}

impl Settings {
    fn load(file: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(file) {
            Ok(text) => match Self::parse(&text) {
                Ok(settings) => (settings, None),
                Err(e) => (
                    Self::default(),
                    Some(format!("No se pudo leer {}: {e}", file.display())),
                ),
            },
            Err(_) => (Self::default(), None),
        }
    }

    /// The options in `text`, one from before the separate FSR choices too
    /// ([`migrate_settings`]).
    fn parse(text: &str) -> anyhow::Result<Self> {
        let mut table: toml::Table = toml::from_str(text)?;
        migrate_settings(&mut table);
        Ok(toml::from_str(&toml::to_string(&table)?)?)
    }

    fn save(&self, file: &Path) -> anyhow::Result<()> {
        std::fs::write(file, toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

/// The source tree: the first folder above the launcher with the marker;
/// the launcher's own folder outside one.
fn project_root() -> PathBuf {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());
    let dir = exe
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    dir.ancestors()
        .find(|a| a.join(ROOT_MARKER).is_file())
        .map(Path::to_path_buf)
        .unwrap_or(dir)
}

/// The `zip.exe` builds there are: beside the launcher, then the tree's
/// release and diagnostics builds.
fn find_zip_builds(root: &Path) -> Vec<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("zip.exe")));
    let mut found: Vec<PathBuf> = Vec::new();
    let candidates = beside.into_iter().chain([
        root.join("zip.exe"),
        root.join("target").join("release").join("zip.exe"),
        root.join("target").join("diag").join("zip.exe"),
    ]);
    for path in candidates {
        let Ok(path) = std::fs::canonicalize(&path) else {
            continue;
        };
        if path.is_file() && !found.contains(&path) {
            found.push(path);
        }
    }
    found
}

/// `path` without the `\\?\` that canonicalizing adds on Windows.
/// The logs of the runs before, kept when the next run starts (the newest
/// as `run.prev.log`, then `run.prev2.log` and so on,
/// [`LOGS_KEPT`] of them): `zip` empties `run.log` as it opens it, and the log of a run
/// that crashed is what is asked for after it, usually once the title has
/// been started again (the crash reports are added to their file, not
/// emptied, so they outlived the log that explains them). An empty log takes
/// no one's place.
fn keep_last_log(logs: &Path) -> std::io::Result<()> {
    let log = logs.join("run.log");
    match std::fs::metadata(&log) {
        Ok(m) if m.len() > 0 => {}
        _ => return Ok(()),
    }
    let kept = |n: usize| logs.join(if n == 1 { "run.prev.log".to_owned() } else { format!("run.prev{n}.log") });
    // Each a place further, the oldest first, up to the first free place (the
    // last one's log goes). One that cannot be moved keeps those before it.
    let free = (1..LOGS_KEPT).find(|&n| !kept(n).exists()).unwrap_or(LOGS_KEPT);
    for n in (1..free).rev() {
        std::fs::rename(kept(n), kept(n + 1))?;
    }
    std::fs::rename(&log, kept(1))
}

/// What `zip` prints while it runs, in the logs folder, when there is no run
/// log; with one, it goes into `run.log` (`ZIP_LOG_SHARED`).
pub const CONSOLE_LOG: &str = "console.log";

/// The files of the run before that a run with its log in one file no
/// longer writes: left from older versions, they would be taken for this
/// run's.
const OLD_SPLIT_LOGS: [&str; 2] = [CONSOLE_LOG, "run-crashes.log"];

/// Logs of earlier runs kept: with the one being written, ten runs.
const LOGS_KEPT: usize = 9;

pub fn display(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(text)
}

/// One argument for `cmd`'s command line.
fn quote(arg: &str) -> String {
    if arg.is_empty() || arg.contains([' ', '\t', '&', '(', ')', '^', '|', '<', '>']) {
        format!("\"{arg}\"")
    } else {
        arg.to_owned()
    }
}

/// `zip` with `args`, as one line for `cmd`.
fn command_line(zip: &Path, args: &[String]) -> String {
    std::iter::once(display(zip))
        .chain(args.iter().cloned())
        .map(|a| quote(&a))
        .collect::<Vec<_>>()
        .join(" ")
}

pub struct Launcher {
    pub root: PathBuf,
    settings: Settings,
    /// What is in the file, to write it again only on a change.
    saved: Settings,
    builds: Vec<PathBuf>,
    status: String,
    config_output: String,
    /// The cache being cleared: what to say when done.
    clearing: Option<std::sync::mpsc::Receiver<String>>,
    /// What `zip cache-check` said of the cache: a run starts only with
    /// every shader of the game in it.
    cache: CacheState,
    /// The `zip.exe` and the game's folder `cache` was asked for: another
    /// of either is asked for again.
    cache_asked_for: Option<(PathBuf, PathBuf)>,
    /// The note `zip shaders` leaves when done, as it was at the last check
    /// (when written; `None`: not there), and when it was last looked at:
    /// a preload that ends in its own window is seen by its change.
    note_seen: Option<std::time::SystemTime>,
    note_looked: Option<std::time::Instant>,
    /// The preload, while it goes and once it ended (until it is closed).
    preload: Option<crate::preload::Preload>,
    /// The game started from here, while it runs and once it ended.
    run: Option<crate::session::Session>,
    /// The end of the preload and of the run were said already.
    preload_seen: bool,
    run_seen: bool,
}

/// What to do where the card's memory is not mapped by the CPU.
const BAR_OFF: &str = "Windows no deja a zip escribir directamente en la memoria de la tarjeta, así que las texturas \
                       y los buffers pasan antes por la memoria del PC. Activa «Resizable BAR» (o «Re-Size BAR \
                       Support») y «Above 4G Decoding» en la BIOS, con el arranque en UEFI (CSM apagado). Si ya \
                       lo están, actualiza el controlador de la tarjeta y Windows 11.";

/// How often the note of a finished preload is looked at.
const NOTE_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// What `zip cache-check` answered (`apps/zip/src/cache_check.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CacheReport {
    /// The note of a finished `zip shaders`, where `zip` keeps it.
    note: PathBuf,
    /// Shader entries in the cache, and those read at this check.
    entries: u64,
    read: u64,
    /// Entries a run could not have read.
    unreadable: u64,
    /// Staging files nobody finished, empty files, and what was removed of
    /// all those.
    left_over: u64,
    empty: u64,
    removed: u64,
    /// `yes`, or why not: `never`, `translator`, `game`, `damaged`.
    warmed: String,
    /// The card `zip` opened, and whether the CPU maps its memory (a
    /// resizable BAR that is on); `None`: an older `zip`, which does not say.
    card: String,
    card_mapped: Option<bool>,
}

impl CacheReport {
    /// The `name=value` lines of `zip cache-check`; `None` without its
    /// `warmed` line (an older `zip`, or something else printed).
    fn parse(text: &str) -> Option<Self> {
        let value = |name: &str| text.lines().find_map(|l| l.trim().strip_prefix(name)?.strip_prefix('='));
        let number = |name: &str| value(name).and_then(|v| v.parse().ok()).unwrap_or(0);
        Some(CacheReport {
            warmed: value("warmed")?.to_owned(),
            note: PathBuf::from(value("note").unwrap_or_default()),
            entries: number("shaders.entries"),
            read: number("shaders.read"),
            unreadable: number("shaders.unreadable"),
            left_over: number("left_over"),
            empty: number("empty"),
            removed: number("removed"),
            card: value("card").unwrap_or_default().to_owned(),
            card_mapped: value("card.mapped").and_then(|v| match v {
                "yes" => Some(true),
                "no" => Some(false),
                _ => None,
            }),
        })
    }

    /// Why a run cannot start, for the window; `None` when it can.
    fn problem(&self) -> Option<String> {
        const PRELOAD: &str = "pulsa «Precargar shaders» y espera a que termine";
        Some(match self.warmed.as_str() {
            "yes" => return None,
            "never" => format!("Los shaders del juego no están en la caché: {PRELOAD}."),
            "translator" => format!(
                "Los shaders de la caché son de otra versión de zip, de otros ajustes o de otra tarjeta: {PRELOAD}."
            ),
            "game" => format!("Los shaders de la caché son de otra carpeta de juego: {PRELOAD}."),
            "damaged" => format!(
                "Había {} shaders dañados en la caché{}: {PRELOAD} para rehacerlos.",
                self.unreadable,
                if self.removed > 0 { " y se han quitado" } else { "" }
            ),
            other => format!("La caché no está lista ({other}): {PRELOAD}."),
        })
    }

    /// What the check found and did, for the status line; `None` when the
    /// cache was whole.
    fn found(&self) -> Option<String> {
        (self.unreadable + self.left_over + self.empty > 0).then(|| {
            format!(
                "Caché revisada: {} shaders dañados, {} archivos a medias y {} vacíos; {} quitados.",
                self.unreadable, self.left_over, self.empty, self.removed
            )
        })
    }
}

/// Where the launcher is with the cache's check.
#[derive(Debug, Default)]
enum CacheState {
    /// Not asked yet (no `zip.exe` or no game chosen, or about to be).
    #[default]
    Unknown,
    Checking(std::sync::mpsc::Receiver<Result<CacheReport, String>>),
    Known(CacheReport),
    /// `zip cache-check` could not be run, or said nothing of use.
    Failed(String),
}

/// Bytes and files under `dir`; links are not followed, and what cannot be
/// read is left out.
fn folder_size(dir: &Path) -> (u64, u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut total = (0, 0);
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            let (bytes, files) = folder_size(&entry.path());
            total = (total.0 + bytes, total.1 + files);
        } else if let Ok(meta) = entry.metadata() {
            total = (total.0 + meta.len(), total.1 + 1);
        }
    }
    total
}

/// Removes what is inside `dir`, keeping `dir`; how many entries could not
/// be removed, and the first error. A link is removed, not what it points
/// at.
fn empty_folder(dir: &Path) -> (usize, Option<String>) {
    empty_folder_but(dir, |_| false)
}

/// The cache's folder of host pipelines, and the lists in it a clearing
/// keeps: which pipelines the title drew with (`zip` starts them while the
/// title loads), which take long, and the static samplers' order
/// (`zip_gpu::pipeline::library`). A few dozen KB, and keyed by the
/// title's shaders and state, not by a translator build.
const PIPELINES_FOLDER: &str = "pipelines";
const PIPELINE_LISTS: [&str; 3] = ["early-pipelines.txt", "slow-pipelines.txt", "static-samplers.txt"];

/// Whether a clearing of the cache keeps `path`, a file of its pipelines'
/// folder.
fn kept_pipeline_list(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| PIPELINE_LISTS.contains(&n))
}

/// Clears the cache in `dir`: all of it but the pipeline lists
/// ([`PIPELINE_LISTS`]). Without them the run after a clearing made every
/// pipeline in play, none while the title loaded (an RTX 3070: 1,921 made,
/// `started_early=0`, about 3 minutes at 0.1 fps); the pipelines
/// themselves (the library, 214 MB there) still go.
/// `ZIP_CLEAR_KEEPS_LISTS=0`: everything, as before.
fn clear_cache_folder(dir: &Path) -> (usize, Option<String>) {
    if !keeps_lists() {
        return empty_folder(dir);
    }
    let pipelines = dir.join(PIPELINES_FOLDER);
    let inside = empty_folder_but(&pipelines, kept_pipeline_list);
    let (failed, first) = empty_folder_but(dir, |p| p == pipelines && p.is_dir());
    (inside.0 + failed, inside.1.or(first))
}

/// Whether a clearing keeps the pipeline lists (`ZIP_CLEAR_KEEPS_LISTS=0`:
/// no).
fn keeps_lists() -> bool {
    std::env::var_os("ZIP_CLEAR_KEEPS_LISTS").is_none_or(|v| v != "0")
}

/// The bytes and files a clearing of the cache in `dir` takes away.
pub fn cache_to_clear(dir: &Path) -> (u64, u64) {
    let (bytes, files) = folder_size(dir);
    if !keeps_lists() {
        return (bytes, files);
    }
    let kept = PIPELINE_LISTS
        .iter()
        .filter_map(|name| std::fs::metadata(dir.join(PIPELINES_FOLDER).join(name)).ok())
        .filter(|m| m.is_file())
        .fold((0, 0), |(b, f), m| (b + m.len(), f + 1));
    (bytes.saturating_sub(kept.0), files.saturating_sub(kept.1))
}

/// As [`empty_folder`], leaving the entries `keep` asks for.
fn empty_folder_but(dir: &Path, keep: impl Fn(&Path) -> bool) -> (usize, Option<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, None);
    };
    let (mut failed, mut first) = (0, None);
    for entry in entries.flatten() {
        let path = entry.path();
        if keep(&path) {
            continue;
        }
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path)),
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
            _ => std::fs::remove_file(&path),
        };
        if let Err(e) = removed {
            failed += 1;
            first.get_or_insert_with(|| format!("{}: {e}", path.display()));
        }
    }
    (failed, first)
}

/// A size for people: GB with one decimal from 1 GiB, MB below.
fn size_text(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let mib = bytes as f64 / MIB;
    if mib >= 1024.0 { format!("{:.1} GB", mib / 1024.0) } else { format!("{mib:.0} MB") }
}

impl Launcher {
    pub fn new() -> Self {
        let root = project_root();
        let (settings, problem) = Settings::load(&root.join(SETTINGS_FILE));
        let builds = find_zip_builds(&root);
        Self {
            saved: settings.clone(),
            settings,
            builds,
            status: problem.unwrap_or_default(),
            config_output: String::new(),
            clearing: None,
            cache: CacheState::Unknown,
            cache_asked_for: None,
            note_seen: None,
            note_looked: None,
            preload: None,
            run: None,
            preload_seen: false,
            run_seen: false,
            root,
        }
    }

    /// The `zip.exe` and the game's folder the cache is checked for.
    fn cache_wanted(&self) -> Option<(PathBuf, PathBuf)> {
        Some((self.zip_exe()?.clone(), self.game_dir()?))
    }

    /// `zip cache-check --repair --game <folder>`: what a run could not
    /// read goes now, not in the middle of play.
    fn cache_check_args(game_dir: &Path) -> Vec<String> {
        ["cache-check", "--repair", "--game"].map(str::to_owned).into_iter().chain([display(game_dir)]).collect()
    }

    /// Asks `zip` about the cache on a thread of its own (it opens the card
    /// and reads the shader entries written since the last time); `update`
    /// reads the answer.
    fn check_cache(&mut self) {
        let Some((zip, game_dir)) = self.cache_wanted() else {
            return;
        };
        let mut command = Command::new(&zip);
        command.args(Self::cache_check_args(&game_dir)).current_dir(&self.root);
        for name in MANAGED_VARS {
            command.env_remove(name);
        }
        // (As the preload: the set of translations is the same as a run's,
        // none of the variables the launcher sets is part of it.)
        command.envs(self.preload_env());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let answer = match command.output() {
                Ok(out) => CacheReport::parse(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| {
                    let said = String::from_utf8_lossy(&out.stderr);
                    let last = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no dijo nada");
                    format!("zip cache-check terminó con {}: {last}", out.status)
                }),
                Err(e) => Err(format!("no se pudo ejecutar zip cache-check: {e}")),
            };
            let _ = tx.send(answer);
        });
        self.cache = CacheState::Checking(rx);
        self.cache_asked_for = Some((zip, game_dir));
    }

    /// When the note of a finished preload was written, if it is there.
    fn note_written(&self) -> Option<std::time::SystemTime> {
        match &self.cache {
            CacheState::Known(report) => std::fs::metadata(&report.note).and_then(|m| m.modified()).ok(),
            _ => None,
        }
    }

    /// Keeps `cache` up to date: takes the answer of a check, and asks
    /// again when the `zip.exe` or the game changed, or the note of a
    /// preload did (one that ended, or began, in its own window).
    /// Takes in what the threads of the launcher did since the last look:
    /// a clearing of the cache, a preload or a run that ended, the cache's
    /// check. The window calls it every second or so.
    pub fn follow(&mut self) {
        if let Some(done) = &self.clearing
            && let Ok(message) = done.try_recv()
        {
            self.status = message;
            self.clearing = None;
            // (What was in it is gone: asked again.)
            self.cache_asked_for = None;
        }
        if let Some(p) = &self.preload
            && p.finished()
            && !self.preload_seen
        {
            self.preload_seen = true;
            let progress = p.progress();
            self.status = match progress.phase {
                crate::preload::Phase::Done => "Precarga terminada.".to_owned(),
                crate::preload::Phase::Cancelled => "Precarga cancelada.".to_owned(),
                _ => format!("No se pudo completar la precarga: {}", progress.message),
            };
            if progress.phase == crate::preload::Phase::Done && progress.shaders > 0 {
                self.settings.shader_count = progress.shaders;
                self.save_if_changed();
            }
            // (The cache changed: asked again.)
            self.cache_asked_for = None;
        }
        if let Some(run) = &self.run
            && let Some(ended) = run.ended()
            && !self.run_seen
        {
            self.run_seen = true;
            self.status = format!("zip terminó: {ended}");
        }
        self.follow_cache();
    }

    fn follow_cache(&mut self) {
        if let CacheState::Checking(answer) = &self.cache {
            let Ok(answer) = answer.try_recv() else { return };
            self.cache = match answer {
                Ok(report) => {
                    if let Some(found) = report.found() {
                        self.status = found;
                    }
                    CacheState::Known(report)
                }
                Err(why) => CacheState::Failed(why),
            };
            self.note_seen = self.note_written();
            self.note_looked = Some(std::time::Instant::now());
        }
        // (A preload changes the cache as it goes: asked again when done.)
        if self.clearing.is_some() || self.preloading() {
            return;
        }
        let wanted = self.cache_wanted();
        if wanted.is_none() {
            self.cache = CacheState::Unknown;
            self.cache_asked_for = None;
            return;
        }
        let mut ask = wanted != self.cache_asked_for;
        if !ask && self.note_looked.is_none_or(|at| at.elapsed() >= NOTE_EVERY) {
            self.note_looked = Some(std::time::Instant::now());
            ask = matches!(self.cache, CacheState::Known(_)) && self.note_written() != self.note_seen;
        }
        if ask {
            self.check_cache();
        }
    }

    /// What of the cache stops a run, if anything; nothing while there is
    /// no `zip.exe` or no game (those are said by themselves).
    fn cache_problem(&self) -> Option<String> {
        self.cache_wanted()?;
        match &self.cache {
            CacheState::Unknown | CacheState::Checking(_) => {
                Some("Revisando la caché de shaders: espera a que termine.".to_owned())
            }
            CacheState::Known(report) => report.problem(),
            CacheState::Failed(why) => Some(format!(
                "No se pudo revisar la caché ({why}). Sin revisarla no se inicia: comprueba que zip.exe es de esta versión."
            )),
        }
    }

    fn zip_exe(&self) -> Option<&PathBuf> {
        self.builds
            .iter()
            .find(|b| display(b) == self.settings.zip_exe)
            .or_else(|| self.builds.first())
    }

    fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Where `ZIP_DUMP_PSO` saves: game-derived, so under `cache` (the one
    /// place in the repository such data may be written to).
    fn pso_dump_dir(&self) -> PathBuf {
        self.root.join("cache").join("pso-dump")
    }

    /// The project's FidelityFX folder, the one `zip` uses.
    fn project_fidelityfx(&self) -> PathBuf {
        self.root.join("fidelityfx")
    }

    /// What stops a run, one line each.
    fn problems(&self) -> Vec<String> {
        let s = &self.settings;
        let mut problems = Vec::new();
        if self.clearing.is_some() {
            problems.push("Borrando la caché: espera a que termine.".into());
        }
        if self.zip_exe().is_none() {
            problems.push("No se encuentra zip.exe: compílalo con `cargo xtask build`.".into());
        }
        if s.game_exe.trim().is_empty() {
            problems.push("Elige el ejecutable del juego.".into());
        } else if !Path::new(s.game_exe.trim()).is_file() {
            problems.push("El ejecutable del juego no existe.".into());
        }
        // A run translates no shader while it plays: all of the game's are
        // in the cache first, and none of them damaged.
        problems.extend(self.cache_problem());
        if s.fsr_version.on() {
            if let Some(why) = s.fsr_quality.unavailable(self.at_4k_on_series_x()) {
                problems.push(format!("FSR {}: {why}", s.fsr_quality.label()));
            }
            if !self.project_fidelityfx().join(FIDELITYFX_DLL).is_file() {
                problems.push(format!(
                    "FSR necesita {FIDELITYFX_DLL}: ejecuta `cargo xtask fidelityfx` \
                     (la deja en la carpeta fidelityfx del proyecto)."
                ));
            }
        }
        // (Without FSR it is not applied: its switch is greyed out.)
        if s.frame_gen && s.fsr_version.on() && !self.project_fidelityfx().join(FRAMEGEN_DLL).is_file() {
            problems.push(format!(
                "Frame Generation necesita {FRAMEGEN_DLL}: ejecuta `cargo xtask fidelityfx` \
                 (la deja en la carpeta fidelityfx del proyecto)."
            ));
        }
        problems
    }

    /// What may go wrong but does not stop a run.
    fn warnings(&self) -> Vec<String> {
        let s = &self.settings;
        let mut warnings = Vec::new();
        if let CacheState::Known(CacheReport { card_mapped: Some(false), .. }) = &self.cache {
            warnings.push(format!("Resizable BAR está apagado: irá más lento. {BAR_OFF}"));
        }
        if !s.fsr_version.on()
            && s.console == Console::SeriesS
            && !s.output.is_empty()
            && s.output != "1920x1080"
        {
            warnings.push(
                "En Series S el juego usa su propio FidelityFX, que solo admite salida 1920x1080: \
                 con otra resolución se cierra al poco (el crash de división por cero del log de VIctory)."
                    .into(),
            );
        }
        let tried = self.fsr_4k_preset().is_some()
            || (s.console == Console::SeriesS
                && s.output == FSR_TRIED_SERIES_S_OUTPUT
                && s.fsr_quality == FsrQuality::Quality);
        if s.fsr_version.on() && s.fsr_quality.unavailable(self.at_4k_on_series_x()).is_none() && !tried {
            warnings.push(
                "Esta combinación de resolución, consola y nivel de FSR no se ha probado todavía. \
                 Probado: 3840x2160 en Series X, o 1920x1080 en Calidad en Series S. \
                 Si el juego se cierra, vuelve a una de esas."
                    .into(),
            );
        }
        if s.frame_cap == FrameCap::Uncapped {
            warnings.push(
                "Sin límite de fotogramas cambia las lecturas que hace el juego de su propia tasa \
                 (ZIP_FRAME_INTERVAL_MS=0: la trata como «sin límite»), y el juego ajusta con ella \
                 cuánto avanzan algunas cosas por fotograma: la física, las animaciones o los scripts \
                 pueden ir distintos. Si algo va mal, vuelve a 60 fps o a la del juego."
                    .into(),
            );
        }
        warnings
    }

    /// The output is 4K and the console Series X: FSR goes through its 4K
    /// presets (`ZIP_FSR_4K`), where Performance works too.
    fn at_4k_on_series_x(&self) -> bool {
        self.settings.console == Console::SeriesX && self.settings.output == FSR_4K_OUTPUT
    }

    /// `ZIP_FSR_4K`'s value, when FSR goes through the 4K presets.
    fn fsr_4k_preset(&self) -> Option<&'static str> {
        let s = &self.settings;
        if s.fsr_version.on() && self.at_4k_on_series_x() {
            s.fsr_quality.preset_4k()
        } else {
            None
        }
    }

    /// `zip`'s arguments for the run.
    fn run_args(&self) -> Vec<String> {
        let s = &self.settings;
        let mut args = vec![
            "run".to_owned(),
            s.game_exe.trim().to_owned(),
            "--console".into(),
            s.console.arg().into(),
            "--unimplemented".into(),
            s.unimplemented.arg().into(),
        ];
        if s.execute {
            args.push("--execute".into());
        }
        let title_args: Vec<&str> = s.title_args.split_whitespace().collect();
        if !title_args.is_empty() {
            args.push("--".into());
            args.extend(title_args.into_iter().map(str::to_owned));
        }
        args
    }

    /// The variables for `zip`: (name, value) set; the other managed ones
    /// are removed.
    fn run_env(&self) -> Vec<(&'static str, String)> {
        let s = &self.settings;
        let mut env = Vec::new();
        if !s.fsr_version.on() {
            if !s.output.is_empty() {
                env.push(("ZIP_OUTPUT", s.output.clone()));
            }
        } else if let Some(preset) = self.fsr_4k_preset() {
            // (The 4K presets set the output themselves.)
            env.push(("ZIP_FSR_4K", preset.to_owned()));
        } else {
            // The title's FidelityFX, served by the PC upscaler, at the
            // output chosen.
            env.push(("ZIP_FSR_PC", "1".to_owned()));
            env.push(("ZIP_UPSCALER", "7".to_owned()));
            if !s.output.is_empty() {
                env.push(("ZIP_OUTPUT", s.output.clone()));
            }
            // (On Series S Quality's 2/3 is the title's own: left alone. A
            // level with no safe scale here does not start: `problems`.)
            if let Some(scale) = s.fsr_quality.ffx_scale()
                && !(s.console == Console::SeriesS && s.fsr_quality == FsrQuality::Quality)
            {
                env.push(("ZIP_FFX_SCALE", scale.to_owned()));
            }
        }
        if let Some(version) = s.fsr_version.value() {
            env.push(("ZIP_FSR_VERSION", version.to_owned()));
        }
        if s.fsr_version.on() && s.frame_gen {
            env.push(("ZIP_FIDELITYFX_FRAMEGEN", s.frame_gen_version.value().to_owned()));
        }
        if s.run_log {
            env.push((
                "ZIP_LOG_FILE",
                display(&self.logs_dir().join("run.log")),
            ));
            // What `zip` prints goes to the same file ([`Launcher::start`]):
            // one file per run, with its crash reports in it.
            env.push(("ZIP_LOG_SHARED", "1".to_owned()));
        }
        env.push(("ZIP_LOG", s.log_level.value().to_owned()));
        // Every pipeline the title creates is written down in the cache, so
        // that the next "Precargar" (`zip warm`) has them to make: without
        // the book `warm` finds none and the run compiles them in play.
        env.push(("ZIP_PIPELINE_BOOK", "1".to_owned()));
        if s.stats_panel {
            env.push(("ZIP_PANEL", "1".to_owned()));
        }
        if s.ambient {
            env.push(("ZIP_AMBIENT", "1".to_owned()));
            if let Some(air) = bound(s.ambient_air) {
                env.push(("ZIP_AMBIENT_AIR", air));
            }
            if let Some(reflect) = bound(s.ambient_reflect) {
                env.push(("ZIP_AMBIENT_REFLECT", reflect));
            }
        }
        if s.ray_tracing {
            env.push(("ZIP_BVH_BUILDER", "1".to_owned()));
        }
        if s.compute_parts {
            env.push(("ZIP_COMPUTE_PARTS", "1".to_owned()));
        }
        if s.drop_log {
            env.push(("ZIP_DROP_LOG", "1".to_owned()));
        }
        if s.inplace_probe {
            env.push(("ZIP_INPLACE_PROBE", "1".to_owned()));
        }
        if s.pso_dump {
            env.push(("ZIP_DUMP_PSO", display(&self.pso_dump_dir())));
        }
        if s.borderless {
            env.push(("ZIP_WINDOW_MODE", "borderless".to_owned()));
        }
        if s.kbm_pc {
            env.push(("ZIP_KBM_PC", "1".to_owned()));
            if let Some(sens) = mouse_sens(s.mouse_sens) {
                env.push(("ZIP_MOUSE_SENS", sens));
            }
            if s.mouse_invert_y {
                env.push(("ZIP_MOUSE_INVERT_Y", "1".to_owned()));
            }
        }
        if let Some(ms) = s.frame_cap.value() {
            env.push(("ZIP_FRAME_INTERVAL_MS", ms.to_owned()));
        }
        env
    }

    fn command(&self, zip: &Path, args: &[String]) -> Command {
        let mut command = Command::new(zip);
        command.args(args).current_dir(&self.root);
        self.apply_env(&mut command);
        command
    }

    fn apply_env(&self, command: &mut Command) {
        for name in MANAGED_VARS {
            command.env_remove(name);
        }
        command.envs(self.run_env());
    }

    /// Starts the run with no console: what `zip` prints goes to
    /// `logs\console.log` (a file, not a pipe: the run outlives the
    /// launcher if it is closed), and when it ends its log is sent if asked.
    pub fn start(&mut self) {
        if self.running() {
            return;
        }
        let Some(zip) = self.zip_exe().cloned() else {
            return;
        };
        if let Some(problem) = self.problems().into_iter().next() {
            self.status = format!("No se pudo iniciar: {problem}");
            return;
        }
        if let Err(e) = std::fs::create_dir_all(self.logs_dir()) {
            self.status = format!("No se pudo crear la carpeta logs: {e}");
            return;
        }
        let kept = if self.settings.run_log { keep_last_log(&self.logs_dir()) } else { Ok(()) };
        let line = command_line(&zip, &self.run_args());
        let mut send = None;
        if self.settings.run_log && self.settings.send_logs && send_log::endpoint().is_some() {
            if !send_log::is_install_id(&self.settings.install_id) {
                self.settings.install_id = send_log::new_install_id();
                self.save_if_changed();
            }
            // The log of the run before, if the launcher was closed before
            // `zip` ended and it never went.
            let (logs, install) = (self.logs_dir(), self.settings.install_id.clone());
            let places = log_places(&self.root, &self.settings);
            {
                let (logs, install, places) = (logs.clone(), install.clone(), places.clone());
                std::thread::spawn(move || {
                    let _ = send_log::send_once(&logs, &logs.join("run.prev.log"), &install, &places);
                });
            }
            // This run's, when `zip` ends.
            send = Some((logs, install, places));
        }
        let command = self.command(&zip, &self.run_args());
        // With the run's log on, what `zip` prints goes into it too: one file.
        let console = if self.settings.run_log {
            for old in OLD_SPLIT_LOGS {
                let _ = std::fs::remove_file(self.logs_dir().join(old));
            }
            self.logs_dir().join("run.log")
        } else {
            self.logs_dir().join(CONSOLE_LOG)
        };
        match crate::session::Session::start(command, &console, send) {
            Ok(session) => {
                self.run = Some(session);
                self.run_seen = false;
                self.status = format!("En marcha: {line}");
            }
            Err(e) => self.status = format!("No se pudo iniciar zip: {e}"),
        }
        // (The run starts all the same: only the log before is lost, as it
        // always was.)
        if let Err(e) = kept {
            self.status += &format!(" (no se pudo conservar el log anterior: {e})");
        }
    }

    /// The game started from here is still running.
    pub fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.ended().is_none())
    }

    /// Ends the game started from here.
    pub fn stop(&mut self) {
        if let Some(run) = &self.run
            && run.ended().is_none()
        {
            run.stop();
            self.status = "Deteniendo zip…".to_owned();
        }
    }

    /// The game's folder, where `zip shaders` looks for its shaders.
    fn game_dir(&self) -> Option<PathBuf> {
        Path::new(self.settings.game_exe.trim())
            .parent()
            .filter(|dir| dir.is_dir())
            .map(Path::to_path_buf)
    }

    /// The preload's variables: only the log level; its output stays in its
    /// console (a log file would take the place of `logs\run.log`, and
    /// `warm`'s worker processes would all write to it).
    fn preload_env(&self) -> Vec<(&'static str, String)> {
        vec![("ZIP_LOG", self.settings.log_level.value().to_owned())]
    }

    /// Starts the preload with no console: the window shows how far it is.
    pub fn preload(&mut self) {
        if self.preloading() || self.running() {
            return;
        }
        let (Some(zip), Some(game_dir)) = (self.zip_exe().cloned(), self.game_dir()) else {
            return;
        };
        let expected = match (&self.cache, self.settings.shader_count) {
            (_, n) if n > 0 => n,
            (CacheState::Known(report), _) => report.entries,
            _ => 0,
        };
        self.preload_seen = false;
        self.preload = Some(crate::preload::Preload::start(
            &zip,
            &game_dir,
            &self.root,
            &MANAGED_VARS,
            self.preload_env(),
            expected,
        ));
        self.status = "Precargando shaders y pipelines…".to_owned();
    }

    /// A preload is going on.
    pub fn preloading(&self) -> bool {
        self.preload.as_ref().is_some_and(|p| !p.finished())
    }

    pub fn cancel_preload(&mut self) {
        if let Some(p) = &self.preload {
            p.cancel();
        }
    }

    /// The loading screen closed: the preload's state goes.
    pub fn dismiss_preload(&mut self) {
        if !self.preloading() {
            self.preload = None;
        }
    }

    /// What the window shows of the preload, if there is one.
    pub fn preload_progress(&self) -> Option<crate::preload::Progress> {
        self.preload.as_ref().map(crate::preload::Preload::progress)
    }

    /// `zip config`'s command, to run outside the lock; `None` without a
    /// `zip.exe`.
    pub fn config_command(&self) -> Option<Command> {
        let zip = self.zip_exe()?;
        let mut command = self.command(zip, &["config".to_owned()]);
        crate::preload::no_window(&mut command);
        Some(command)
    }

    /// Runs `zip config` (no lock held: it takes a moment) and says what it
    /// printed.
    pub fn run_config(mut command: Command) -> String {
        match command.output() {
            Ok(out) => {
                let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&out.stderr));
                if !out.status.success() {
                    text.push_str(&format!("\n(zip config terminó con {})", out.status));
                }
                text
            }
            Err(e) => format!("No se pudo ejecutar zip config: {e}"),
        }
    }

    pub fn set_config_output(&mut self, text: String) {
        self.config_output = text;
    }

    /// Opens `<root>\<name>` in Explorer, making it first.
    pub fn open_folder(&mut self, name: &str) {
        let dir = self.root.join(name);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status = format!("No se pudo crear la carpeta {name}: {e}");
            return;
        }
        if let Err(e) = Command::new("explorer").arg(display(&dir)).spawn() {
            self.status = format!("No se pudo abrir la carpeta {name}: {e}");
        }
    }

    pub fn save_if_changed(&mut self) {
        if self.settings == self.saved {
            return;
        }
        match self.settings.save(&self.root.join(SETTINGS_FILE)) {
            Ok(()) => self.saved = self.settings.clone(),
            Err(e) => {
                self.status = format!("No se pudieron guardar las opciones: {e}");
                // (Not again every frame.)
                self.saved = self.settings.clone();
            }
        }
    }


    /// The cache `zip` uses by default: the project's `cache` folder
    /// (`zip_core::policy::project_cache_dir`), only derived data.
    fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// Empties the cache on a thread of its own (gigabytes of small files
    /// take a while); `update` reads how it went.
    pub fn clear_cache(&mut self) {
        if self.clearing.is_some() || self.preloading() {
            return;
        }
        let dir = self.cache_dir();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (bytes, _) = cache_to_clear(&dir);
            let message = match clear_cache_folder(&dir) {
                (0, _) => format!("Caché borrada: {} liberados.", size_text(bytes)),
                (failed, error) => format!(
                    "Caché borrada en parte: {failed} elementos no se pudieron borrar \
                     (¿está zip abierto?): {}",
                    error.unwrap_or_default()
                ),
            };
            let _ = tx.send(message);
        });
        self.clearing = Some(rx);
        self.status = "Borrando la caché…".to_owned();
    }
}

/// One choice of a list in the window: the value as kept in the options,
/// what it says, and why it cannot be picked, if so.
#[derive(Debug, Serialize)]
pub struct Choice {
    value: serde_json::Value,
    label: String,
    disabled: Option<String>,
}

fn choices<T: Serialize + Copy>(all: &[T], label: impl Fn(T) -> String, why: impl Fn(T) -> Option<String>) -> Vec<Choice> {
    all.iter()
        .map(|&v| Choice { value: serde_json::to_value(v).unwrap_or_default(), label: label(v), disabled: why(v) })
        .collect()
}

/// The lists the window offers.
#[derive(Debug, Serialize)]
pub struct Choices {
    console: Vec<Choice>,
    unimplemented: Vec<Choice>,
    output: Vec<Choice>,
    fsr_version: Vec<Choice>,
    fsr_quality: Vec<Choice>,
    frame_gen_version: Vec<Choice>,
    log_level: Vec<Choice>,
    frame_cap: Vec<Choice>,
    mouse_sens_max: f32,
    ambient_bound_max: f32,
}

/// The cache's state, as the window shows it.
#[derive(Debug, Serialize)]
pub struct CacheView {
    /// `none` (nothing to check yet), `checking`, `ready`, `missing` or
    /// `failed`.
    state: &'static str,
    text: String,
    entries: u64,
}

/// Whether the card's memory is mapped by the CPU (a resizable BAR), as the
/// window shows it.
#[derive(Debug, Serialize)]
pub struct BarView {
    /// `none` (not known: no check yet, or a `zip` that does not say), `on`
    /// or `off`.
    state: &'static str,
    text: String,
    /// The card and what to do, for the line's tooltip.
    detail: String,
}

/// The game started from here.
#[derive(Debug, Serialize)]
pub struct RunView {
    running: bool,
    elapsed_ms: u64,
    ended: Option<String>,
    console: String,
}

/// Everything the window shows, at once.
#[derive(Debug, Serialize)]
pub struct View {
    version: &'static str,
    root: String,
    settings: Settings,
    builds: Vec<String>,
    zip_exe: Option<String>,
    game_name: String,
    problems: Vec<String>,
    warnings: Vec<String>,
    status: String,
    status_bad: bool,
    cache: CacheView,
    bar: BarView,
    clearing: bool,
    can_preload: bool,
    preload: Option<crate::preload::Progress>,
    run: Option<RunView>,
    command_line: String,
    config_output: String,
    send_log_available: bool,
    choices: Choices,
}

impl Launcher {
    /// The options as the window sends them back.
    pub fn set_settings(&mut self, settings: Settings) {
        // (Kept by the launcher, not the window.)
        let (install_id, shader_count) = (self.settings.install_id.clone(), self.settings.shader_count);
        self.settings = Settings { install_id, shader_count, ..settings };
        self.save_if_changed();
    }

    pub fn set_game_exe(&mut self, path: &Path) {
        self.settings.game_exe = display(path);
        self.save_if_changed();
    }

    pub fn game_exe(&self) -> &str {
        self.settings.game_exe.trim()
    }

    pub fn rescan_builds(&mut self) {
        self.builds = find_zip_builds(&self.root);
    }

    /// The run as PowerShell lines, for who wants to start it by hand.
    fn command_text(&self) -> String {
        let mut text = String::new();
        for (name, value) in self.run_env() {
            text.push_str(&format!("$env:{name} = \"{value}\"\n"));
        }
        let zip = self.zip_exe().map_or_else(|| "zip.exe".to_owned(), |p| display(p));
        text.push_str(&format!("& \"{zip}\""));
        for arg in self.run_args() {
            text.push(' ');
            text.push_str(&quote(&arg));
        }
        text
    }

    fn cache_view(&self) -> CacheView {
        let (state, text, entries) = match (&self.cache, self.cache_wanted()) {
            (_, None) => ("none", String::new(), 0),
            (CacheState::Unknown | CacheState::Checking(_), _) => ("checking", "Revisando la caché…".to_owned(), 0),
            (CacheState::Known(r), _) => match r.problem() {
                None => ("ready", format!("{} shaders en caché", r.entries), r.entries),
                Some(why) => ("missing", why, r.entries),
            },
            (CacheState::Failed(why), _) => ("failed", why.clone(), 0),
        };
        CacheView { state, text, entries }
    }

    fn bar_view(&self) -> BarView {
        let CacheState::Known(report) = &self.cache else {
            return BarView { state: "none", text: "Resizable BAR".to_owned(), detail: String::new() };
        };
        let card = if report.card.is_empty() { "La tarjeta".to_owned() } else { report.card.clone() };
        match report.card_mapped {
            Some(true) => BarView {
                state: "on",
                text: "Resizable BAR activo".to_owned(),
                detail: format!("{card}: zip escribe directamente en la memoria de la tarjeta."),
            },
            Some(false) => BarView { state: "off", text: "Resizable BAR apagado".to_owned(), detail: format!("{card}: {BAR_OFF}") },
            None => BarView { state: "none", text: "Resizable BAR".to_owned(), detail: String::new() },
        }
    }

    fn choices(&self) -> Choices {
        let at_4k = self.at_4k_on_series_x();
        let mut output = vec![Choice { value: "".into(), label: "La del juego".into(), disabled: None }];
        output.extend(MODES.iter().map(|m| Choice { value: (*m).into(), label: m.replace('x', " × "), disabled: None }));
        Choices {
            console: choices(&Console::ALL, |v| v.label().into(), |_| None),
            unimplemented: choices(&Unimplemented::ALL, |v| v.label().into(), |_| None),
            output,
            fsr_version: choices(&FsrVersion::ALL, |v| v.label().into(), |_| None),
            fsr_quality: choices(&FsrQuality::ALL, |v| v.label().into(), |v| v.unavailable(at_4k).map(str::to_owned)),
            frame_gen_version: choices(&FrameGenVersion::ALL, |v| v.label().into(), |_| None),
            log_level: choices(&LogLevel::ALL, |v| v.label().into(), |_| None),
            frame_cap: choices(&FrameCap::ALL, |v| v.label().into(), |_| None),
            mouse_sens_max: MOUSE_SENS_MAX,
            ambient_bound_max: AMBIENT_BOUND_MAX,
        }
    }

    pub fn view(&self) -> View {
        let status_bad = self.status.starts_with("No se pud");
        View {
            version: VERSION,
            root: display(&self.root),
            settings: self.settings.clone(),
            builds: self.builds.iter().map(|b| display(b)).collect(),
            zip_exe: self.zip_exe().map(|p| display(p)),
            game_name: Path::new(self.game_exe())
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            problems: self.problems(),
            warnings: self.warnings(),
            status: self.status.clone(),
            status_bad,
            cache: self.cache_view(),
            bar: self.bar_view(),
            clearing: self.clearing.is_some(),
            can_preload: self.zip_exe().is_some() && self.game_dir().is_some() && self.clearing.is_none(),
            preload: self.preload_progress(),
            run: self.run.as_ref().map(|r| {
                let ended = r.ended();
                RunView {
                    running: ended.is_none(),
                    elapsed_ms: r.elapsed_ms(),
                    ended,
                    console: r.console_tail(48 * 1024),
                }
            }),
            command_line: self.command_text(),
            config_output: self.config_output.clone(),
            send_log_available: send_log::endpoint().is_some(),
            choices: self.choices(),
        }
    }
}

/// The workspace's version, shown in the title bar and beside the heading
/// so a report says which build it came from.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The paths a log loses before it is sent ([`send_log::scrub`]): the
/// game's folder, the project's and the user's.
fn log_places(root: &Path, settings: &Settings) -> Vec<(String, &'static str)> {
    let mut places = Vec::new();
    if let Some(dir) = Path::new(settings.game_exe.trim()).parent() {
        places.push((display(dir), "<juego>"));
    }
    places.push((display(root), "<zip>"));
    if let Some(home) = std::env::var_os("USERPROFILE") {
        places.push((display(Path::new(&home)), "~"));
    }
    places
}

/// `zip-launcher --send-log`, which the run's console starts when `zip`
/// has ended: sends the run's log if the options still ask for it, with no
/// window.
pub fn send_run_log() {
    let root = project_root();
    let (settings, _) = Settings::load(&root.join(SETTINGS_FILE));
    if !(settings.run_log && settings.send_logs) {
        return;
    }
    let logs = root.join("logs");
    let _ = send_log::send_once(&logs, &logs.join("run.log"), &settings.install_id, &log_places(&root, &settings));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launcher(settings: Settings) -> Launcher {
        Launcher {
            root: PathBuf::from(r"C:\project"),
            saved: settings.clone(),
            settings,
            builds: Vec::new(),
            status: String::new(),
            config_output: String::new(),
            clearing: None,
            cache: CacheState::Unknown,
            cache_asked_for: None,
            note_seen: None,
            note_looked: None,
            preload: None,
            run: None,
            preload_seen: false,
            run_seen: false,
        }
    }

    /// A launcher with a `zip.exe` and a game chosen, both files that exist
    /// (this test executable), as the cache's check wants them.
    fn ready_launcher() -> Launcher {
        let exe = std::env::current_exe().unwrap();
        let mut l = launcher(Settings { game_exe: display(&exe), zip_exe: display(&exe), ..Settings::default() });
        l.builds = vec![exe];
        l
    }

    const ANSWER: &str = "cache=C:\\project\\cache\nnote=C:\\project\\cache\\shaders\\warmed.txt\nshaders.entries=4536\n\
                          shaders.read=12\nshaders.unreadable=0\nshaders.earlier_build=3\nleft_over=0\nempty=0\nremoved=0\nwarmed=yes\n";

    #[test]
    fn the_answer_of_the_cache_check_is_read() {
        let report = CacheReport::parse(ANSWER).unwrap();
        assert_eq!((report.entries, report.read, report.unreadable, report.removed), (4536, 12, 0, 0));
        assert_eq!(report.note, PathBuf::from(r"C:\project\cache\shaders\warmed.txt"));
        assert!(report.problem().is_none() && report.found().is_none());
        assert_eq!(CacheReport::parse("error: unrecognized subcommand 'cache-check'"), None, "an older zip");
        assert_eq!((report.card.as_str(), report.card_mapped), ("", None), "a zip that does not say");
        let with = |mapped: &str| {
            CacheReport::parse(&format!("card=AMD Radeon RX 7700 XT\ncard.mapped={mapped}\n{ANSWER}")).unwrap()
        };
        assert_eq!((with("yes").card.as_str(), with("yes").card_mapped), ("AMD Radeon RX 7700 XT", Some(true)));
        assert_eq!(with("no").card_mapped, Some(false));
        assert_eq!(with("perhaps").card_mapped, None);
        let damaged = ANSWER
            .replace("shaders.unreadable=0", "shaders.unreadable=7")
            .replace("removed=0", "removed=8")
            .replace("left_over=0", "left_over=1")
            .replace("warmed=yes", "warmed=damaged");
        let report = CacheReport::parse(&damaged).unwrap();
        assert!(report.problem().unwrap().contains("7 shaders dañados en la caché y se han quitado"));
        assert_eq!(report.found().unwrap(), "Caché revisada: 7 shaders dañados, 1 archivos a medias y 0 vacíos; 8 quitados.");
    }

    /// No run without every shader of the game in the cache: not while the
    /// cache is being checked, not when the check could not be made, and not
    /// for any of the reasons `zip cache-check` gives.
    #[test]
    fn a_run_starts_only_with_the_shaders_warmed() {
        let mut l = ready_launcher();
        assert_eq!(
            Launcher::cache_check_args(Path::new(r"D:\my game")),
            ["cache-check", "--repair", "--game", r"D:\my game"]
        );
        assert!(l.problems().join("\n").contains("Revisando la caché de shaders"), "not asked yet");
        let (_tx, rx) = std::sync::mpsc::channel();
        l.cache = CacheState::Checking(rx);
        assert!(l.problems().join("\n").contains("Revisando la caché de shaders"));
        l.cache = CacheState::Failed("zip cache-check terminó con 2".to_owned());
        assert!(l.problems().join("\n").contains("Sin revisarla no se inicia"));
        for (why, said) in [
            ("never", "no están en la caché"),
            ("translator", "otra versión de zip"),
            ("game", "otra carpeta de juego"),
            ("damaged", "dañados"),
            ("something new", "no está lista (something new)"),
        ] {
            l.cache = CacheState::Known(CacheReport::parse(&ANSWER.replace("warmed=yes", &format!("warmed={why}"))).unwrap());
            let problems = l.problems().join("\n");
            assert!(problems.contains(said) && problems.contains("Precargar shaders"), "{why}: {problems}");
        }
        l.cache = CacheState::Known(CacheReport::parse(ANSWER).unwrap());
        assert_eq!(l.problems(), Vec::<String>::new());
        // Without a game there is nothing to check, and that is what is said.
        l.settings.game_exe.clear();
        l.cache = CacheState::Unknown;
        assert_eq!(l.problems(), ["Elige el ejecutable del juego."]);
    }

    #[test]
    fn the_options_round_trip_and_missing_ones_take_defaults() {
        let s = Settings {
            game_exe: r"D:\game\title.exe".into(),
            console: Console::SeriesS,
            fsr_version: FsrVersion::Fsr4,
            fsr_quality: FsrQuality::Balanced,
            frame_gen: true,
            frame_gen_version: FrameGenVersion::Fsr4,
            output: "2560x1440".into(),
            ..Settings::default()
        };
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(text.contains("console = \"series-s\""), "{text}");
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
        let partial: Settings = toml::from_str("game_exe = 'x.exe'").unwrap();
        assert!(partial.execute && partial.run_log && partial.stats_panel);
        assert_eq!(partial.console, Console::SeriesX);
    }

    #[test]
    fn the_stats_panel_is_on_unless_turned_off() {
        let mut l = launcher(Settings::default());
        let panel = |l: &Launcher| l.run_env().contains(&("ZIP_PANEL", "1".to_owned()));
        assert!(panel(&l));
        l.settings.stats_panel = false;
        // (Not set; and as a managed variable, one left in the environment is removed.)
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_PANEL"));
        assert!(MANAGED_VARS.contains(&"ZIP_PANEL"));
        assert!(!panel(&l));
    }

    #[test]
    fn the_run_is_zip_run_with_the_chosen_options() {
        let l = launcher(Settings {
            game_exe: r"D:\my game\title.exe".into(),
            console: Console::SeriesS,
            unimplemented: Unimplemented::Zero,
            title_args: " -a  -b ".into(),
            ..Settings::default()
        });
        assert_eq!(
            l.run_args(),
            [
                "run",
                r"D:\my game\title.exe",
                "--console",
                "series-s",
                "--unimplemented",
                "zero",
                "--execute",
                "--",
                "-a",
                "-b"
            ]
        );
    }

    #[test]
    fn fsr_sets_its_preset_and_leaves_the_output_alone() {
        let mut l = launcher(Settings {
            output: "2560x1440".into(),
            run_log: false,
            ..Settings::default()
        });
        assert_eq!(
            l.run_env(),
            [
                ("ZIP_OUTPUT", "2560x1440".to_owned()),
                ("ZIP_LOG", "info".to_owned()),
                ("ZIP_PIPELINE_BOOK", "1".to_owned()),
                ("ZIP_PANEL", "1".to_owned()),
            ]
        );
        // With FSR the output chosen is kept: the PC upscaler serves the
        // title's FidelityFX at it.
        l.settings.fsr_version = FsrVersion::Fsr4;
        assert_eq!(
            l.run_env(),
            [
                ("ZIP_FSR_PC", "1".to_owned()),
                ("ZIP_UPSCALER", "7".to_owned()),
                ("ZIP_OUTPUT", "2560x1440".to_owned()),
                ("ZIP_FFX_SCALE", FFX_QUALITY_SCALE.to_owned()),
                ("ZIP_LOG", "info".to_owned()),
                ("ZIP_PIPELINE_BOOK", "1".to_owned()),
                ("ZIP_PANEL", "1".to_owned()),
            ]
        );
        // 4K on Series X: the 4K presets, which set the output themselves.
        l.settings.output = FSR_4K_OUTPUT.into();
        let env = l.run_env();
        assert!(env.contains(&("ZIP_FSR_4K", "quality".to_owned())));
        assert!(!env.iter().any(|(name, _)| ["ZIP_OUTPUT", "ZIP_FSR_PC", "ZIP_FFX_SCALE"].contains(name)));
        l.settings.fsr_quality = FsrQuality::Performance;
        assert!(l.run_env().contains(&("ZIP_FSR_4K", "performance".to_owned())));
    }

    #[test]
    fn performance_needs_the_4k_presets_and_ultra_performance_is_not_there_yet() {
        let mut l = launcher(Settings {
            fsr_version: FsrVersion::Fsr4,
            fsr_quality: FsrQuality::Performance,
            output: FSR_4K_OUTPUT.into(),
            ..Settings::default()
        });
        let level = |l: &Launcher| {
            let label = l.settings.fsr_quality.label();
            l.problems().into_iter().any(|p| p.contains(label))
        };
        assert!(!level(&l));
        l.settings.console = Console::SeriesS;
        assert!(level(&l), "no 4K presets on Series S");
        // (Not sent at 0.5 where it crashed.)
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_FFX_SCALE"));
        l.settings.console = Console::SeriesX;
        l.settings.output = "1920x1080".into();
        assert!(level(&l));
        l.settings.output = FSR_4K_OUTPUT.into();
        l.settings.fsr_quality = FsrQuality::UltraPerformance;
        assert!(level(&l));
        assert_eq!(l.fsr_4k_preset(), None);
        // `zip` takes 0.5 to 1.0; the scales sent are in it.
        for q in FsrQuality::ALL {
            if let Some(scale) = q.ffx_scale() {
                let s: f32 = scale.parse().unwrap();
                assert!(s > 0.5 && s <= 1.0, "{q:?}");
            }
        }
    }

    #[test]
    fn an_old_settings_file_keeps_its_choices() {
        let old = |text: &str| Settings::parse(text).unwrap();
        let s = old("fsr = \"1080p\"\nfsr_mode = \"quality\"\nfsr_version = \"auto\"\nframe_gen = \"fsr4\"\n");
        assert_eq!(
            (s.fsr_version, s.fsr_quality, s.output.as_str(), s.frame_gen, s.frame_gen_version),
            (FsrVersion::Fsr4, FsrQuality::Quality, "1920x1080", true, FrameGenVersion::Fsr4)
        );
        let s = old("fsr = \"1080p\"\nfsr_version = \"fsr3\"\nframe_gen = \"off\"\n");
        assert_eq!((s.fsr_version, s.fsr_quality, s.frame_gen), (FsrVersion::Fsr3, FsrQuality::Balanced, false));
        let s = old("fsr = \"performance\"\noutput = \"1920x1080\"\n");
        assert_eq!(
            (s.fsr_version, s.fsr_quality, s.output.as_str()),
            (FsrVersion::Fsr4, FsrQuality::Performance, FSR_4K_OUTPUT)
        );
        let s = old("fsr = \"off\"\nfsr_version = \"auto\"\noutput = \"2560x1440\"\ngame_exe = 'x.exe'\n");
        assert_eq!((s.fsr_version, s.output.as_str(), s.game_exe.as_str()), (FsrVersion::Off, "2560x1440", "x.exe"));
        // A new file reads as written.
        let new = Settings { fsr_version: FsrVersion::Fsr3, frame_gen: true, ..Settings::default() };
        assert_eq!(Settings::parse(&toml::to_string_pretty(&new).unwrap()).unwrap(), new);
    }

    #[test]
    fn the_run_log_is_in_the_projects_logs_folder() {
        let l = launcher(Settings::default());
        assert!(
            l.run_env()
                .contains(&("ZIP_LOG_FILE", r"C:\project\logs\run.log".to_owned()))
        );
        // `zip`'s own output goes to that file too.
        assert!(l.run_env().contains(&("ZIP_LOG_SHARED", "1".to_owned())));
        assert!(MANAGED_VARS.contains(&"ZIP_LOG_SHARED"));
        let off = launcher(Settings { run_log: false, ..Settings::default() });
        assert!(!off.run_env().iter().any(|(name, _)| *name == "ZIP_LOG_SHARED"));
    }

    #[test]
    fn the_log_of_the_run_before_is_kept_when_a_run_starts() {
        let logs = std::env::temp_dir().join(format!("zip-launcher-logs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&logs);
        std::fs::create_dir_all(&logs).unwrap();
        let (log, kept) = (logs.join("run.log"), logs.join("run.prev.log"));
        // No log yet: nothing to keep.
        keep_last_log(&logs).unwrap();
        assert!(!kept.exists());
        std::fs::write(&log, "the run that crashed\n").unwrap();
        keep_last_log(&logs).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "the run that crashed\n");
        assert!(!log.exists(), "zip makes it anew");
        // The next one takes its place, and it goes one further.
        std::fs::write(&log, "the run after\n").unwrap();
        keep_last_log(&logs).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "the run after\n");
        assert_eq!(std::fs::read_to_string(logs.join("run.prev2.log")).unwrap(), "the run that crashed
");
        // An empty log (a run that never wrote) takes no one's place.
        std::fs::write(&log, "").unwrap();
        keep_last_log(&logs).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "the run after\n");
        assert!(!logs.join("run.prev3.log").exists());
        // The newest nine, newest first.
        for n in 0..20 {
            std::fs::write(&log, format!("run {n}
")).unwrap();
            keep_last_log(&logs).unwrap();
        }
        for n in 2..=LOGS_KEPT {
            let text = std::fs::read_to_string(logs.join(format!("run.prev{n}.log"))).unwrap();
            assert_eq!(text, format!("run {}
", 20 - n));
        }
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "run 19
");
        assert!(!logs.join(format!("run.prev{}.log", LOGS_KEPT + 1)).exists());
        std::fs::remove_dir_all(logs).unwrap();
    }

    #[test]
    fn fsr_needs_its_dll() {
        let l = launcher(Settings {
            fsr_version: FsrVersion::Fsr4,
            console: Console::SeriesS,
            ..Settings::default()
        });
        let problems = l.problems().join("\n");
        assert!(problems.contains(FIDELITYFX_DLL), "{problems}");
    }

    #[test]
    fn fsr_uses_the_projects_fidelityfx_folder() {
        let root = tempfile_root();
        std::fs::create_dir_all(root.join("fidelityfx")).unwrap();
        std::fs::write(root.join("fidelityfx").join(FIDELITYFX_DLL), b"").unwrap();
        let mut l = launcher(Settings {
            fsr_version: FsrVersion::Fsr4,
            ..Settings::default()
        });
        l.root = root.clone();
        assert!(!l.problems().iter().any(|p| p.contains(FIDELITYFX_DLL)));
        // (Left unset for zip, which uses the same folder.)
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_FIDELITYFX_DIR"));
        std::fs::remove_dir_all(root).unwrap();
    }

    fn tempfile_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("zip-launcher-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn series_s_above_1080p_is_warned_of() {
        let mut l = launcher(Settings {
            console: Console::SeriesS,
            output: "2560x1440".into(),
            ..Settings::default()
        });
        assert_eq!(l.warnings().len(), 1);
        l.settings.output = "1920x1080".into();
        assert!(l.warnings().is_empty());
    }

    #[test]
    fn fsr_at_1080p_on_series_s_keeps_the_titles_scale_and_is_the_tried_one() {
        let mut l = launcher(Settings {
            fsr_version: FsrVersion::Fsr4,
            console: Console::SeriesS,
            output: "1920x1080".into(),
            run_log: false,
            ..Settings::default()
        });
        assert_eq!(
            l.run_env(),
            [
                ("ZIP_FSR_PC", "1".to_owned()),
                ("ZIP_UPSCALER", "7".to_owned()),
                ("ZIP_OUTPUT", "1920x1080".to_owned()),
                ("ZIP_LOG", "info".to_owned()),
                ("ZIP_PIPELINE_BOOK", "1".to_owned()),
                ("ZIP_PANEL", "1".to_owned()),
            ]
        );
        assert!(l.warnings().is_empty());
        // 2/3 of 1080p is 720p, as the title computes it.
        let scale: f32 = FFX_QUALITY_SCALE.parse().unwrap();
        assert_eq!([1920.0f32, 1080.0].map(|v| (v * scale) as u32), [1280, 720]);
        // Balanced changes the scale: not tried, warned of.
        l.settings.fsr_quality = FsrQuality::Balanced;
        assert!(l.run_env().contains(&("ZIP_FFX_SCALE", FFX_BALANCED_SCALE.to_owned())));
        assert_eq!(l.warnings().len(), 1);
        // AMD's Balanced ratio.
        let s: f32 = FFX_BALANCED_SCALE.parse().unwrap();
        assert!((1.0 / s - 1.7).abs() < 1e-4);
        // Series X at 1080p: FidelityFX's own scale there is 1.0, so it is sent.
        l.settings.fsr_quality = FsrQuality::Quality;
        l.settings.console = Console::SeriesX;
        assert!(l.run_env().contains(&("ZIP_FFX_SCALE", FFX_QUALITY_SCALE.to_owned())));
        assert_eq!(l.warnings().len(), 1);
        // The 4K presets are the tried ones on Series X.
        l.settings.output = FSR_4K_OUTPUT.into();
        assert!(l.warnings().is_empty());
    }

    #[test]
    fn bound_keeps_two_decimals_at_most() {
        assert_eq!(bound(0.35000002).as_deref(), Some("0.35"));
        assert_eq!(bound(2.0).as_deref(), Some("2"));
        assert_eq!(bound(0.0), None);
        assert_eq!(bound(f32::NAN), None);
    }

    #[test]
    fn the_compute_pipelines_of_parts_are_off_unless_asked_for() {
        let mut l = launcher(Settings::default());
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_COMPUTE_PARTS"));
        assert!(MANAGED_VARS.contains(&"ZIP_COMPUTE_PARTS"));
        l.settings.compute_parts = true;
        assert!(l.run_env().contains(&("ZIP_COMPUTE_PARTS", "1".to_owned())));
    }

    #[test]
    fn the_ambient_stand_in_sends_its_bounds_only_when_on() {
        let mut l = launcher(Settings {
            ambient_air: 1.5,
            ambient_reflect: 0.0,
            ..Settings::default()
        });
        let has = |l: &Launcher, name: &str| l.run_env().iter().any(|(n, _)| *n == name);
        assert!(!has(&l, "ZIP_AMBIENT") && !has(&l, "ZIP_AMBIENT_AIR"));
        l.settings.ambient = true;
        let env = l.run_env();
        assert!(env.contains(&("ZIP_AMBIENT", "1".to_owned())));
        assert!(env.contains(&("ZIP_AMBIENT_AIR", "1.5".to_owned())));
        // 0: the title's own, not sent.
        assert!(!has(&l, "ZIP_AMBIENT_REFLECT"));
        for name in ["ZIP_AMBIENT", "ZIP_AMBIENT_AIR", "ZIP_AMBIENT_REFLECT"] {
            assert!(MANAGED_VARS.contains(&name));
        }
    }

    #[test]
    fn ray_tracing_is_off_unless_asked_for() {
        let mut l = launcher(Settings::default());
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_BVH_BUILDER"));
        assert!(MANAGED_VARS.contains(&"ZIP_BVH_BUILDER"));
        l.settings.ray_tracing = true;
        assert!(l.run_env().contains(&("ZIP_BVH_BUILDER", "1".to_owned())));
    }

    #[test]
    fn the_drop_log_is_off_unless_asked_for() {
        let mut l = launcher(Settings::default());
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_DROP_LOG"));
        assert!(MANAGED_VARS.contains(&"ZIP_DROP_LOG"));
        l.settings.drop_log = true;
        assert!(l.run_env().contains(&("ZIP_DROP_LOG", "1".to_owned())));
    }

    #[test]
    fn the_in_place_probe_is_off_unless_asked_for() {
        let mut l = launcher(Settings::default());
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_INPLACE_PROBE"));
        assert!(MANAGED_VARS.contains(&"ZIP_INPLACE_PROBE"));
        l.settings.inplace_probe = true;
        assert!(l.run_env().contains(&("ZIP_INPLACE_PROBE", "1".to_owned())));
    }

    /// `ZIP_WC_NO_BACK` left textures the GPU writes black (what shaders
    /// write into write-combined title memory stayed on the card, and the
    /// texture pass read older bytes): the launcher never sets it, and one
    /// left in the environment is taken out.
    #[test]
    fn shader_writes_stay_copied_back() {
        let l = launcher(Settings::default());
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_WC_NO_BACK"));
        assert!(MANAGED_VARS.contains(&"ZIP_WC_NO_BACK"));
    }

    #[test]
    fn pipeline_descriptions_are_dumped_into_the_cache_only_when_asked() {
        let mut l = launcher(Settings::default());
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_DUMP_PSO"));
        assert!(MANAGED_VARS.contains(&"ZIP_DUMP_PSO"));
        l.settings.pso_dump = true;
        assert!(
            l.run_env()
                .contains(&("ZIP_DUMP_PSO", r"C:\project\cache\pso-dump".to_owned()))
        );
    }

    #[test]
    fn the_preload_keeps_its_output_off_the_runs_log() {
        let l = launcher(Settings {
            log_level: LogLevel::Debug,
            ..Settings::default()
        });
        // (No log file: it would replace the run's.)
        assert_eq!(l.preload_env(), [("ZIP_LOG", "debug".to_owned())]);
    }

    #[test]
    fn frame_generation_rides_on_fsr() {
        // (A folder of its own: tests run on several threads at once.)
        let root = std::env::temp_dir().join(format!("zip-launcher-framegen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("fidelityfx");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FIDELITYFX_DLL), b"").unwrap();
        let mut l = launcher(Settings {
            fsr_version: FsrVersion::Fsr4,
            console: Console::SeriesS,
            frame_gen_version: FrameGenVersion::Fsr4,
            ..Settings::default()
        });
        l.root = root.clone();
        let framegen = |l: &Launcher| {
            l.run_env()
                .into_iter()
                .find(|(name, _)| *name == "ZIP_FIDELITYFX_FRAMEGEN")
                .map(|(_, v)| v)
        };
        // Off unless turned on, whatever its version.
        assert_eq!(framegen(&l), None);
        l.settings.frame_gen = true;
        assert_eq!(framegen(&l).as_deref(), Some("4"));
        // Without its DLL it does not start; with it, it does.
        assert!(l.problems().iter().any(|p| p.contains(FRAMEGEN_DLL)));
        std::fs::write(dir.join(FRAMEGEN_DLL), b"").unwrap();
        assert!(!l.problems().iter().any(|p| p.contains(FRAMEGEN_DLL)));
        l.settings.frame_gen_version = FrameGenVersion::Fsr3;
        assert_eq!(framegen(&l).as_deref(), Some("1"));
        // Without FSR it is not applied, and does not stop the run.
        l.settings.fsr_version = FsrVersion::Off;
        assert_eq!(framegen(&l), None);
        std::fs::remove_file(dir.join(FRAMEGEN_DLL)).unwrap();
        assert!(!l.problems().iter().any(|p| p.contains("Frame Generation")));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// FSR 3.1 is asked for only when chosen; one left in the environment is
    /// taken out otherwise.
    #[test]
    fn the_fsr_version_is_set_only_when_fsr_3_is_chosen() {
        let version = |l: &Launcher| {
            l.run_env()
                .into_iter()
                .find(|(name, _)| *name == "ZIP_FSR_VERSION")
                .map(|(_, v)| v)
        };
        let mut l = launcher(Settings {
            fsr_version: FsrVersion::Fsr4,
            ..Settings::default()
        });
        assert_eq!(version(&l), None, "4.1.2 where offered");
        assert!(MANAGED_VARS.contains(&"ZIP_FSR_VERSION"));
        l.settings.fsr_version = FsrVersion::Fsr3;
        assert_eq!(version(&l).as_deref(), Some("3"));
        // The 4K presets load the same upscaler.
        l.settings.output = FSR_4K_OUTPUT.into();
        assert_eq!(version(&l).as_deref(), Some("3"));
        // Without FSR no upscaler of the PC is loaded.
        l.settings.fsr_version = FsrVersion::Off;
        assert_eq!(version(&l), None);
        assert!(!l.run_env().iter().any(|(name, _)| ["ZIP_FSR_4K", "ZIP_FSR_PC", "ZIP_UPSCALER"].contains(name)));
    }

    /// The value of `name` in the run's variables, if set.
    fn env_value(l: &Launcher, name: &str) -> Option<String> {
        l.run_env().into_iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    #[test]
    fn the_window_is_borderless_only_when_asked() {
        let mut l = launcher(Settings::default());
        assert_eq!(env_value(&l, "ZIP_WINDOW_MODE"), None, "a normal window, as before");
        assert!(MANAGED_VARS.contains(&"ZIP_WINDOW_MODE"));
        l.settings.borderless = true;
        assert_eq!(env_value(&l, "ZIP_WINDOW_MODE").as_deref(), Some("borderless"));
        let text = toml::to_string_pretty(&l.settings).unwrap();
        assert!(text.contains("borderless = true"), "{text}");
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), l.settings);
    }

    /// The mouse's settings go only with the PC layout, and the sensitivity
    /// only when it is not `zip`'s own default.
    #[test]
    fn the_pc_keyboard_and_mouse_send_their_settings_only_when_on() {
        let mut l = launcher(Settings {
            mouse_sens: 3.5,
            mouse_invert_y: true,
            ..Settings::default()
        });
        for name in ["ZIP_KBM_PC", "ZIP_MOUSE_SENS", "ZIP_MOUSE_INVERT_Y"] {
            assert!(MANAGED_VARS.contains(&name), "{name}");
            assert_eq!(env_value(&l, name), None, "{name}");
        }
        l.settings.kbm_pc = true;
        assert_eq!(env_value(&l, "ZIP_KBM_PC").as_deref(), Some("1"));
        assert_eq!(env_value(&l, "ZIP_MOUSE_SENS").as_deref(), Some("3.5"));
        assert_eq!(env_value(&l, "ZIP_MOUSE_INVERT_Y").as_deref(), Some("1"));
        l.settings.mouse_sens = MOUSE_SENS_DEFAULT;
        l.settings.mouse_invert_y = false;
        assert_eq!(env_value(&l, "ZIP_MOUSE_SENS"), None);
        assert_eq!(env_value(&l, "ZIP_MOUSE_INVERT_Y"), None);
        // A file from before them reads as off, at zip's sensitivity.
        let old: Settings = toml::from_str("game_exe = 'x.exe'").unwrap();
        assert!(!old.kbm_pc && !old.mouse_invert_y);
        assert_eq!(old.mouse_sens, MOUSE_SENS_DEFAULT);
        assert_eq!(mouse_sens(0.0), None);
        assert_eq!(mouse_sens(f32::NAN), None);
    }

    /// "La del juego" leaves the variable unset; the others are the
    /// intervals `zip` takes, and uncapped is warned of.
    #[test]
    fn the_frame_cap_sets_the_interval_only_when_chosen() {
        let mut l = launcher(Settings::default());
        assert_eq!(env_value(&l, "ZIP_FRAME_INTERVAL_MS"), None, "the title's own, as before");
        assert!(MANAGED_VARS.contains(&"ZIP_FRAME_INTERVAL_MS"));
        assert!(l.warnings().is_empty());
        for (cap, fps) in [(FrameCap::Fps30, 30.0), (FrameCap::Fps40, 40.0), (FrameCap::Fps60, 60.0)] {
            l.settings.frame_cap = cap;
            let ms: f64 = env_value(&l, "ZIP_FRAME_INTERVAL_MS").unwrap().parse().unwrap();
            // (`zip_loader::frame_rate` gives the title `1000 / ms` rounded.)
            assert_eq!((1000.0 / ms).round(), fps, "{cap:?}");
            assert!(l.warnings().is_empty(), "{cap:?}");
        }
        l.settings.frame_cap = FrameCap::Uncapped;
        assert_eq!(env_value(&l, "ZIP_FRAME_INTERVAL_MS").as_deref(), Some("0"));
        assert!(l.warnings().iter().any(|w| w.contains("Sin límite")));
        let text = toml::to_string_pretty(&l.settings).unwrap();
        assert!(text.contains("frame_cap = \"uncapped\""), "{text}");
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), l.settings);
        assert_eq!(toml::from_str::<Settings>("game_exe = 'x.exe'").unwrap().frame_cap, FrameCap::Game);
    }

    /// With every new option at its default, the run's variables are those
    /// of before them.
    #[test]
    fn the_new_options_change_nothing_by_default() {
        let l = launcher(Settings { run_log: false, ..Settings::default() });
        assert_eq!(
            l.run_env(),
            [
                ("ZIP_LOG", "info".to_owned()),
                ("ZIP_PIPELINE_BOOK", "1".to_owned()),
                ("ZIP_PANEL", "1".to_owned()),
            ]
        );
    }

    #[test]
    fn clearing_the_cache_empties_its_folder_and_keeps_it() {
        let cache = std::env::temp_dir().join(format!("zip-launcher-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        std::fs::create_dir_all(cache.join("shaders").join("deep")).unwrap();
        std::fs::write(cache.join("shaders").join("deep").join("a.bin"), [0u8; 1000]).unwrap();
        std::fs::write(cache.join("images.bin"), [0u8; 24]).unwrap();
        assert_eq!(folder_size(&cache), (1024, 2));
        assert_eq!(empty_folder(&cache), (0, None));
        assert!(cache.is_dir(), "the folder itself stays");
        assert_eq!(folder_size(&cache), (0, 0));
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
        std::fs::remove_dir_all(&cache).unwrap();
        // A folder that is not there: nothing to do, nothing failed.
        assert_eq!(folder_size(&cache), (0, 0));
        assert_eq!(empty_folder(&cache), (0, None));
        // The cache's clearing keeps the pipeline lists, and only them.
        let pipelines = cache.join(PIPELINES_FOLDER);
        std::fs::create_dir_all(pipelines.join("sub")).unwrap();
        std::fs::write(pipelines.join("host-pipelines.bin"), [0u8; 100]).unwrap();
        std::fs::write(pipelines.join("other.txt"), [0u8; 3]).unwrap();
        std::fs::write(pipelines.join("sub").join("early-pipelines.txt"), [0u8; 4]).unwrap();
        for name in PIPELINE_LISTS {
            std::fs::write(pipelines.join(name), [0u8; 10]).unwrap();
        }
        std::fs::write(cache.join("shaders.bin"), [0u8; 50]).unwrap();
        assert_eq!(cache_to_clear(&cache), (157, 4));
        assert_eq!(clear_cache_folder(&cache), (0, None));
        let mut left: Vec<String> =
            std::fs::read_dir(&pipelines).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, PIPELINE_LISTS);
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1, "only the pipelines' folder");
        assert_eq!(cache_to_clear(&cache), (0, 0));
        std::fs::remove_dir_all(&cache).unwrap();
        assert_eq!(size_text(5 * 1024 * 1024), "5 MB");
        assert_eq!(size_text(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }

    #[test]
    fn arguments_with_spaces_are_quoted() {
        assert_eq!(quote(r"D:\my game\t.exe"), r#""D:\my game\t.exe""#);
        assert_eq!(quote("--execute"), "--execute");
        assert_eq!(quote(""), "\"\"");
    }
}
