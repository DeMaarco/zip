//! `zip-launcher`: a window with the basic run options that starts
//! `zip run` with them.
//!
//! It works from wherever the project is: the source tree is the first
//! folder above the launcher with the `.zip-root` marker (`cargo xtask
//! build` puts `zip-launcher.exe` in it), and `zip.exe` is looked for beside
//! the launcher and in that tree's `target\release` and `target\diag`. The
//! options are kept in `zip-launcher.toml` beside it (git-ignored: it holds
//! paths to your files).

#![windows_subsystem = "windows"]

use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui;
use serde::{Deserialize, Serialize};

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
const MANAGED_VARS: [&str; 24] = [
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
    "ZIP_DROP_LOG",
    "ZIP_DUMP_PSO",
    "ZIP_INPLACE",
    "ZIP_TEXTURE_STAGE_MS",
    "ZIP_WC_NO_BACK",
    "ZIP_WINDOW_MODE",
    "ZIP_KBM_PC",
    "ZIP_MOUSE_SENS",
    "ZIP_MOUSE_INVERT_Y",
    "ZIP_FRAME_INTERVAL_MS",
];
/// `zip`'s mouse-look sensitivity when `ZIP_MOUSE_SENS` is unset
/// (`zip_hle`'s `gameinput::mouse_sens`); the launcher sends it only when
/// it differs.
const MOUSE_SENS_DEFAULT: f32 = 2.0;
/// The most the sensitivity goes to in the window.
const MOUSE_SENS_MAX: f32 = 10.0;
/// What "Ajustes de rendimiento experimentales" sets: switches other forks
/// measured as faster that are off here by default.
/// - `ZIP_INPLACE=1`: windows of title memory in private memory read in
///   place, not copied (Solarpancake/VIctory-7700XT, RX 7700 XT: the CPU's
///   34.6 to 26.3 ms a frame).
/// - `ZIP_TEXTURE_STAGE_MS=12`: the texture pass's time a frame, 250 ms
///   here (EpicCrash05/victory-amd-6700xt: median frame 5 ms shorter;
///   textures streamed in show some half a second later).
///
/// Not `ZIP_WC_NO_BACK=1` (it was one of them): what shaders write into
/// write-combined title memory stays on the card, while the texture pass
/// still reads its textures out of title memory and never asks that switch,
/// so a texture the GPU writes there is uploaded with older bytes. With it,
/// an RX 7700 XT run had many black textures (2026-12-01); it stays in
/// [`MANAGED_VARS`], so one left in the environment is taken out.
const FAST_VARS: [(&str, &str); 2] = [("ZIP_INPLACE", "1"), ("ZIP_TEXTURE_STAGE_MS", "12")];
/// The most the ambient bounds go to in the window (multiples of the light
/// around; 0: the title's own).
const AMBIENT_BOUND_MAX: f32 = 8.0;
/// FSR 1080p: the output size, and the render scales FidelityFX is given:
/// Quality is its Series S constant (on Series X it multiplies by 1.0),
/// Balanced is AMD's 1/1.7.
const FSR_1080P_OUTPUT: &str = "1920x1080";
const FSR_1080P_SCALE: &str = "0.6666667";
const FSR_1080P_BALANCED_SCALE: &str = "0.5882353";

/// FSR 1080p's render scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FsrMode {
    /// 2/3: 1280x720 to 1080p, the title's own on Series S.
    Quality,
    /// 1/1.7: about 1129x635 to 1080p (`ZIP_FFX_SCALE`; not tried yet).
    #[default]
    Balanced,
}

impl FsrMode {
    const ALL: [Self; 2] = [Self::Quality, Self::Balanced];

    /// `ZIP_FFX_SCALE`'s value.
    fn scale(self) -> &'static str {
        match self {
            Self::Quality => FSR_1080P_SCALE,
            Self::Balanced => FSR_1080P_BALANCED_SCALE,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Quality => "Calidad (1280x720 a 1920x1080)",
            Self::Balanced => "Equilibrado (≈1129x635 a 1920x1080)",
        }
    }
}

#[cfg(windows)]
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Fsr {
    #[default]
    Off,
    Quality,
    Balanced,
    Performance,
    /// The title's own FidelityFX path at 1080p, served by the PC upscaler
    /// (`ZIP_FSR_PC`), with FidelityFX picked (`ZIP_UPSCALER=7`).
    #[serde(rename = "1080p")]
    Fsr1080p,
}

impl Fsr {
    const ALL: [Self; 5] = [
        Self::Off,
        Self::Fsr1080p,
        Self::Quality,
        Self::Balanced,
        Self::Performance,
    ];

    /// `ZIP_FSR_4K`'s value; `None` when off or not a 4K preset.
    fn value(self) -> Option<&'static str> {
        match self {
            Self::Off | Self::Fsr1080p => None,
            Self::Quality => Some("quality"),
            Self::Balanced => Some("balanced"),
            Self::Performance => Some("performance"),
        }
    }

    /// The output it fixes, if any.
    fn output(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Fsr1080p => Some(FSR_1080P_OUTPUT),
            Self::Quality | Self::Balanced | Self::Performance => Some("3840x2160"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Desactivado",
            Self::Fsr1080p => "1080p (FidelityFX del juego a 1920x1080)",
            Self::Quality => "4K Calidad (2560x1440 a 4K)",
            Self::Balanced => "4K Equilibrado (2258x1270 a 4K)",
            Self::Performance => "4K Rendimiento (1920x1080 a 4K)",
        }
    }
}

/// Which PC upscaler serves the title's FidelityFX (`ZIP_FSR_VERSION`). The
/// title asks for its FSR 3.1 whatever its menu says; `zip` serves it with
/// FSR 4.1.2 wherever the card's driver offers it, else with the newest 3.1
/// it has (`zip_hle`'s `fidelityfx::choose`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FsrVersion {
    /// 4.1.2 where offered, else 3.1 (`ZIP_FSR_VERSION` unset).
    #[default]
    Auto,
    /// 3.1 even where 4 is offered (`ZIP_FSR_VERSION=3`): the one every
    /// D3D12 card has, and no machine learning.
    Fsr3,
}

impl FsrVersion {
    const ALL: [Self; 2] = [Self::Auto, Self::Fsr3];

    /// `ZIP_FSR_VERSION`'s value; `None`: unset.
    fn value(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Fsr3 => Some("3"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automática (FSR 4.1.2 si la tarjeta lo admite, si no 3.1)",
            Self::Fsr3 => "FSR 3.1",
        }
    }
}

/// AMD frame generation on the upscaled frames (`ZIP_FIDELITYFX_FRAMEGEN`);
/// it needs the PC upscaler serving the title's, so an FSR option.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum FrameGen {
    #[default]
    Off,
    /// Mode 1: FSR 3 frame generation (analytical).
    Fsr3,
    /// Mode 4: FSR 4.0.2 (ML) with the title's camera; where the driver
    /// does not offer it for the card, `zip` falls back to FSR 3.
    Fsr4,
}

impl FrameGen {
    const ALL: [Self; 3] = [Self::Off, Self::Fsr3, Self::Fsr4];

    /// `ZIP_FIDELITYFX_FRAMEGEN`'s value; `None` when off.
    fn value(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Fsr3 => Some("1"),
            Self::Fsr4 => Some("4"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Desactivado",
            Self::Fsr3 => "FSR 3",
            Self::Fsr4 => "FSR 4 (ML, experimental; si la tarjeta no lo admite, FSR 3)",
        }
    }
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

/// `ZIP_MOUSE_SENS`'s value: two decimals at most, `None` for `zip`'s own
/// default or a value that is not a positive number.
fn mouse_sens(value: f32) -> Option<String> {
    bound(value).filter(|text| *text != bound(MOUSE_SENS_DEFAULT).unwrap_or_default())
}

/// The options, as kept in `zip-launcher.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// The title's executable.
    game_exe: String,
    console: Console,
    unimplemented: Unimplemented,
    /// `--execute`: start the title (else stop after binding it).
    execute: bool,
    /// `ZIP_OUTPUT`, one of [`MODES`]; empty: the title's own setting.
    output: String,
    fsr: Fsr,
    /// FSR 1080p's render scale.
    fsr_mode: FsrMode,
    /// Which PC upscaler serves the title's, with an FSR option only.
    fsr_version: FsrVersion,
    /// Frame generation, with an FSR option only.
    frame_gen: FrameGen,
    /// `ZIP_LOG_FILE=<root>\logs\run.log` (crash reports then go to
    /// `logs\run-crashes.log`); the log of the run before is kept
    /// ([`keep_last_log`]).
    run_log: bool,
    log_level: LogLevel,
    /// `ZIP_PANEL=1`: the F3 stats panel shown from the start (F3 still
    /// hides and shows it while the game runs).
    stats_panel: bool,
    /// `ZIP_AMBIENT=1`: the stand-in for the indirect light the title traces
    /// rays for (without the ray-tracing builder they find nothing).
    ambient: bool,
    /// `ZIP_AMBIENT_AIR`: the most the air scatters, as a multiple of the
    /// light around; 0: the title's. Only with `ambient`.
    ambient_air: f32,
    /// `ZIP_AMBIENT_REFLECT`: the most a missed reflection ray brings, as a
    /// multiple of the light around; 0: the title's sky. Only with `ambient`.
    ambient_reflect: f32,
    /// `ZIP_DROP_LOG=1`: the frame-rate lines also say why draws and
    /// dispatches were dropped (the ray-tracing builder's, when off, too).
    drop_log: bool,
    /// `ZIP_DUMP_PSO=<root>\cache\pso-dump`: each distinct description the
    /// title hands device methods 0x1c8 and 0x218 saved as a file.
    pso_dump: bool,
    /// [`FAST_VARS`]: the experimental speed switches.
    fast: bool,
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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_exe: String::new(),
            console: Console::default(),
            unimplemented: Unimplemented::default(),
            execute: true,
            output: String::new(),
            fsr: Fsr::default(),
            fsr_mode: FsrMode::default(),
            fsr_version: FsrVersion::default(),
            frame_gen: FrameGen::default(),
            run_log: true,
            log_level: LogLevel::default(),
            stats_panel: true,
            ambient: false,
            ambient_air: 0.0,
            ambient_reflect: 0.0,
            drop_log: false,
            pso_dump: false,
            fast: false,
            borderless: false,
            kbm_pc: false,
            mouse_sens: MOUSE_SENS_DEFAULT,
            mouse_invert_y: false,
            frame_cap: FrameCap::default(),
            title_args: String::new(),
            zip_exe: String::new(),
        }
    }
}

impl Settings {
    fn load(file: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(file) {
            Ok(text) => match toml::from_str(&text) {
                Ok(settings) => (settings, None),
                Err(e) => (
                    Self::default(),
                    Some(format!("No se pudo leer {}: {e}", file.display())),
                ),
            },
            Err(_) => (Self::default(), None),
        }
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
/// The log of the run before, kept as `run.prev.log` when the next run
/// starts: `zip` empties `run.log` as it opens it, and the log of a run
/// that crashed is what is asked for after it, usually once the title has
/// been started again (the crash reports are added to their file, not
/// emptied, so they outlived the log that explains them). One is kept, and
/// an empty log takes no one's place.
fn keep_last_log(logs: &Path) -> std::io::Result<()> {
    let log = logs.join("run.log");
    match std::fs::metadata(&log) {
        Ok(m) if m.len() > 0 => std::fs::rename(&log, logs.join("run.prev.log")),
        _ => Ok(()),
    }
}

fn display(path: &Path) -> String {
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

/// An ambient bound for `zip`: two decimals at most, `None` for 0 (the
/// title's own) or a value that is not a positive number.
fn bound(value: f32) -> Option<String> {
    if !(value.is_finite() && value >= 0.005) {
        return None;
    }
    let text = format!("{value:.2}");
    Some(text.trim_end_matches('0').trim_end_matches('.').to_owned())
}

/// `zip` with `args`, as one line for `cmd`.
fn command_line(zip: &Path, args: &[String]) -> String {
    std::iter::once(display(zip))
        .chain(args.iter().cloned())
        .map(|a| quote(&a))
        .collect::<Vec<_>>()
        .join(" ")
}

struct Launcher {
    root: PathBuf,
    settings: Settings,
    /// What is in the file, to write it again only on a change.
    saved: Settings,
    builds: Vec<PathBuf>,
    status: String,
    config_output: String,
}

impl Launcher {
    fn new() -> Self {
        let root = project_root();
        let (settings, problem) = Settings::load(&root.join(SETTINGS_FILE));
        let builds = find_zip_builds(&root);
        Self {
            saved: settings.clone(),
            settings,
            builds,
            status: problem.unwrap_or_default(),
            config_output: String::new(),
            root,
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
        if self.zip_exe().is_none() {
            problems.push("No se encuentra zip.exe: compílalo con `cargo xtask build`.".into());
        }
        if s.game_exe.trim().is_empty() {
            problems.push("Elige el ejecutable del juego.".into());
        } else if !Path::new(s.game_exe.trim()).is_file() {
            problems.push("El ejecutable del juego no existe.".into());
        }
        if s.fsr != Fsr::Off {
            if s.fsr.value().is_some() && s.console != Console::SeriesX {
                problems.push("FSR 4K solo funciona en modo Series X (en Series S usa FSR 1080p).".into());
            }
            if !self.project_fidelityfx().join(FIDELITYFX_DLL).is_file() {
                problems.push(format!(
                    "FSR necesita {FIDELITYFX_DLL}: ejecuta `cargo xtask fidelityfx` \
                     (la deja en la carpeta fidelityfx del proyecto)."
                ));
            }
        }
        // (Without FSR it is not applied: its selector is greyed out.)
        if s.frame_gen != FrameGen::Off
            && s.fsr != Fsr::Off
            && !self.project_fidelityfx().join(FRAMEGEN_DLL).is_file()
        {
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
        if s.fsr == Fsr::Off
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
        if s.fsr == Fsr::Fsr1080p && s.fsr_mode == FsrMode::Balanced {
            warnings.push(
                "FSR 1080p Equilibrado cambia la escala de FidelityFX del juego (ZIP_FFX_SCALE=0.588): \
                 sin probar todavía. Con 0.5 el juego se cerró a los 49 s (división por cero); \
                 si se cierra, vuelve a Calidad."
                    .into(),
            );
        } else if s.fsr == Fsr::Fsr1080p && s.console == Console::SeriesX {
            warnings.push(
                "FSR 1080p en Series X cambia la escala de FidelityFX del juego (ZIP_FFX_SCALE): \
                 sin probar todavía. En Series S esa escala ya es la del juego."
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
        match s.fsr {
            // (With FSR 4K the output is 4K and `ZIP_OUTPUT` is not applied.)
            Fsr::Quality | Fsr::Balanced | Fsr::Performance => {
                env.extend(s.fsr.value().map(|preset| ("ZIP_FSR_4K", preset.to_owned())));
            }
            Fsr::Fsr1080p => {
                env.push(("ZIP_FSR_PC", "1".to_owned()));
                env.push(("ZIP_UPSCALER", "7".to_owned()));
                env.push(("ZIP_OUTPUT", FSR_1080P_OUTPUT.to_owned()));
                // (On Series S Quality's 2/3 is the title's own: left alone.)
                if s.console == Console::SeriesX || s.fsr_mode != FsrMode::Quality {
                    env.push(("ZIP_FFX_SCALE", s.fsr_mode.scale().to_owned()));
                }
            }
            Fsr::Off if !s.output.is_empty() => env.push(("ZIP_OUTPUT", s.output.clone())),
            Fsr::Off => {}
        }
        if s.fsr != Fsr::Off
            && let Some(version) = s.fsr_version.value()
        {
            env.push(("ZIP_FSR_VERSION", version.to_owned()));
        }
        if s.fsr != Fsr::Off
            && let Some(mode) = s.frame_gen.value()
        {
            env.push(("ZIP_FIDELITYFX_FRAMEGEN", mode.to_owned()));
        }
        if s.run_log {
            env.push((
                "ZIP_LOG_FILE",
                display(&self.logs_dir().join("run.log")),
            ));
        }
        env.push(("ZIP_LOG", s.log_level.value().to_owned()));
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
        if s.drop_log {
            env.push(("ZIP_DROP_LOG", "1".to_owned()));
        }
        if s.pso_dump {
            env.push(("ZIP_DUMP_PSO", display(&self.pso_dump_dir())));
        }
        if s.fast {
            env.extend(FAST_VARS.iter().map(|&(name, value)| (name, value.to_owned())));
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

    /// Starts the run in a console of its own that stays open after it, so
    /// what `zip` printed can be read.
    fn start(&mut self) {
        let Some(zip) = self.zip_exe().cloned() else {
            return;
        };
        let mut kept = Ok(());
        if self.settings.run_log {
            if let Err(e) = std::fs::create_dir_all(self.logs_dir()) {
                self.status = format!("No se pudo crear la carpeta logs: {e}");
                return;
            }
            kept = keep_last_log(&self.logs_dir());
        }
        let line = command_line(&zip, &self.run_args());
        let env = self.run_env();
        self.status = match self.open_console(&line, env) {
            Ok(()) => format!("Iniciado: {line}"),
            Err(e) => format!("No se pudo iniciar zip: {e}"),
        };
        // (The run starts all the same: only the log before is lost, as it
        // always was.)
        if let Err(e) = kept {
            self.status += &format!(" (no se pudo conservar el log anterior: {e})");
        }
    }

    /// The game's folder, where `zip shaders` looks for its shaders.
    fn game_dir(&self) -> Option<PathBuf> {
        Path::new(self.settings.game_exe.trim())
            .parent()
            .filter(|dir| dir.is_dir())
            .map(Path::to_path_buf)
    }

    /// The preload: `zip shaders <game folder>` (every shader translated into
    /// the cache), then `zip warm` (the host pipelines earlier runs wrote
    /// down, made into the driver's cache). Both go on where they stopped,
    /// so running it again only does what is missing.
    fn preload_line(&self, zip: &Path, game_dir: &Path) -> String {
        let shaders = command_line(zip, &["shaders".to_owned(), display(game_dir)]);
        let warm = command_line(zip, &["warm".to_owned()]);
        // `&`, not `&&`: the pipelines are made even if some shader fails.
        format!("{shaders} & {warm}")
    }

    /// The preload's variables: only the log level; its output stays in its
    /// console (a log file would take the place of `logs\run.log`, and
    /// `warm`'s worker processes would all write to it).
    fn preload_env(&self) -> Vec<(&'static str, String)> {
        vec![("ZIP_LOG", self.settings.log_level.value().to_owned())]
    }

    /// Starts the preload in a console of its own, like a run.
    fn preload(&mut self) {
        let (Some(zip), Some(game_dir)) = (self.zip_exe().cloned(), self.game_dir()) else {
            return;
        };
        let line = self.preload_line(&zip, &game_dir);
        let env = self.preload_env();
        self.status = match self.open_console(&line, env) {
            Ok(()) => "Precargando shaders y pipelines en otra ventana…".to_owned(),
            Err(e) => format!("No se pudo iniciar la precarga: {e}"),
        };
    }

    /// `line` in a new console that stays open after it, with the managed
    /// variables set to `env` (the others of them removed).
    fn open_console(&self, line: &str, env: Vec<(&'static str, String)>) -> std::io::Result<()> {
        let mut command = Command::new("cmd");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // `/k "<line>"`: cmd takes off the outer quotes and keeps the rest.
            command
                .raw_arg(format!("/k \"{line}\""))
                .creation_flags(CREATE_NEW_CONSOLE);
        }
        command.current_dir(&self.root);
        for name in MANAGED_VARS {
            command.env_remove(name);
        }
        command.envs(env);
        command.spawn().map(drop)
    }

    /// `zip config`, its output shown in the window.
    fn check_config(&mut self) {
        let Some(zip) = self.zip_exe().cloned() else {
            return;
        };
        let mut command = self.command(&zip, &["config".to_owned()]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        self.config_output = match command.output() {
            Ok(out) => {
                let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&out.stderr));
                if !out.status.success() {
                    text.push_str(&format!("\n(zip config terminó con {})", out.status));
                }
                text
            }
            Err(e) => format!("No se pudo ejecutar zip config: {e}"),
        };
    }

    /// Opens `<root>\<name>` in Explorer, making it first.
    fn open_folder(&mut self, name: &str) {
        let dir = self.root.join(name);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status = format!("No se pudo crear la carpeta {name}: {e}");
            return;
        }
        if let Err(e) = Command::new("explorer").arg(&dir).spawn() {
            self.status = format!("No se pudo abrir la carpeta {name}: {e}");
        }
    }

    fn save_if_changed(&mut self) {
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

    fn options(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.settings;
        egui::Grid::new("options")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Ejecutable del juego");
                ui.horizontal(|ui| {
                    if ui.button("Examinar…").clicked() {
                        let mut dialog = rfd::FileDialog::new()
                            .set_title("Ejecutable del juego")
                            .add_filter("Ejecutable", &["exe"]);
                        if let Some(dir) = Path::new(s.game_exe.trim()).parent()
                            && dir.is_dir()
                        {
                            dialog = dialog.set_directory(dir);
                        }
                        if let Some(file) = dialog.pick_file() {
                            s.game_exe = display(&file);
                        }
                    }
                    ui.add(egui::TextEdit::singleline(&mut s.game_exe).desired_width(f32::INFINITY));
                });
                ui.end_row();

                ui.label("Consola");
                egui::ComboBox::from_id_salt("console")
                    .selected_text(s.console.label())
                    .show_ui(ui, |ui| {
                        for c in Console::ALL {
                            ui.selectable_value(&mut s.console, c, c.label());
                        }
                    });
                ui.end_row();

                ui.label("Resolución de salida");
                ui.add_enabled_ui(s.fsr == Fsr::Off, |ui| {
                    let fixed = s.fsr.output().map(|o| format!("{o} (la fija FSR)"));
                    let shown = match &fixed {
                        Some(fixed) => fixed.as_str(),
                        None if s.output.is_empty() => "La del juego",
                        None => s.output.as_str(),
                    };
                    egui::ComboBox::from_id_salt("output")
                        .selected_text(shown.to_owned())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut s.output, String::new(), "La del juego");
                            for mode in MODES {
                                ui.selectable_value(&mut s.output, mode.to_owned(), mode);
                            }
                        });
                });
                ui.end_row();

                ui.label("FSR (upscaler de PC)");
                egui::ComboBox::from_id_salt("fsr")
                    .selected_text(s.fsr.label())
                    .show_ui(ui, |ui| {
                        for f in Fsr::ALL {
                            ui.selectable_value(&mut s.fsr, f, f.label());
                        }
                    });
                ui.end_row();

                ui.label("Calidad de FSR 1080p");
                ui.add_enabled_ui(s.fsr == Fsr::Fsr1080p, |ui| {
                    egui::ComboBox::from_id_salt("fsr_mode")
                        .selected_text(s.fsr_mode.label())
                        .show_ui(ui, |ui| {
                            for m in FsrMode::ALL {
                                ui.selectable_value(&mut s.fsr_mode, m, m.label());
                            }
                        });
                })
                .response
                .on_disabled_hover_text("Solo con FSR 1080p (los modos 4K llevan su calidad en el nombre).");
                ui.end_row();

                ui.label("Versión de FSR");
                ui.add_enabled_ui(s.fsr != Fsr::Off, |ui| {
                    let shown = if s.fsr == Fsr::Off {
                        "Necesita FSR (1080p o 4K)"
                    } else {
                        s.fsr_version.label()
                    };
                    egui::ComboBox::from_id_salt("fsr_version")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for v in FsrVersion::ALL {
                                ui.selectable_value(&mut s.fsr_version, v, v.label());
                            }
                        });
                })
                .response
                .on_hover_text(
                    "El juego pide su FSR 3.1 diga lo que diga su menú, y zip lo sirve con el FSR 4.1.2 \
                     del PC si la tarjeta lo admite. FSR 3.1 no usa aprendizaje automático y funciona \
                     en cualquier tarjeta D3D12; su imagen es distinta de la de FSR 4 (ZIP_FSR_VERSION=3). \
                     El panel F3 dice cuál se está usando.",
                );
                ui.end_row();

                ui.label("Frame Generation");
                ui.add_enabled_ui(s.fsr != Fsr::Off, |ui| {
                    let shown = if s.fsr == Fsr::Off {
                        "Necesita FSR (1080p o 4K)"
                    } else {
                        s.frame_gen.label()
                    };
                    egui::ComboBox::from_id_salt("frame_gen")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for g in FrameGen::ALL {
                                ui.selectable_value(&mut s.frame_gen, g, g.label());
                            }
                        });
                })
                .response
                .on_hover_text(
                    "Inserta un fotograma generado entre cada dos escalados por FSR \
                     (AMD FidelityFX Frame Generation).",
                );
                ui.end_row();

                ui.label("Luz indirecta");
                ui.checkbox(&mut s.ambient, "Estimarla (ZIP_AMBIENT=1)").on_hover_text(
                    "Sin ray tracing los rayos del juego no encuentran nada: los interiores quedan \
                     negros y el aire solo lleva la luz del cielo (un velo marrón al atardecer). \
                     Esto la estima a partir de lo que se ve en pantalla.",
                );
                ui.end_row();

                let bounds = [
                    (
                        "Límite de la neblina",
                        &mut s.ambient_air,
                        "Lo más que dispersa el aire, en múltiplos de la luz de alrededor \
                         (ZIP_AMBIENT_AIR). 0: lo del juego.",
                    ),
                    (
                        "Límite de reflejos del cielo",
                        &mut s.ambient_reflect,
                        "Lo más que trae un reflejo que no encontró nada, en múltiplos de la luz \
                         de alrededor (ZIP_AMBIENT_REFLECT): sin rayos, el cielo se refleja a \
                         plena fuerza en ojos y superficies mojadas incluso a la sombra. 0: lo del juego.",
                    ),
                ];
                for (label, value, hint) in bounds {
                    ui.label(label);
                    ui.add_enabled_ui(s.ambient, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::DragValue::new(value)
                                    .range(0.0..=AMBIENT_BOUND_MAX)
                                    .speed(0.05)
                                    .fixed_decimals(2),
                            );
                            ui.weak(if *value < 0.005 { "lo del juego" } else { "× la luz de alrededor" });
                        });
                    })
                    .response
                    .on_hover_text(hint)
                    .on_disabled_hover_text("Necesita «Luz indirecta: estimarla».");
                    ui.end_row();
                }

                ui.label("Límite de fotogramas");
                egui::ComboBox::from_id_salt("frame_cap")
                    .selected_text(s.frame_cap.label())
                    .show_ui(ui, |ui| {
                        for c in FrameCap::ALL {
                            ui.selectable_value(&mut s.frame_cap, c, c.label());
                        }
                    })
                    .response
                    .on_hover_text(
                        "El ritmo al que zip empieza cada fotograma, y la tasa que se le da al juego en \
                         lugar de la suya (ZIP_FRAME_INTERVAL_MS). «La del juego» no cambia nada.",
                    );
                ui.end_row();

                ui.label("Ventana");
                ui.checkbox(&mut s.borderless, "Sin bordes a pantalla completa (ZIP_WINDOW_MODE=borderless)")
                    .on_hover_text(
                        "La ventana del juego cubre su monitor sin marco desde el inicio. F11 o Alt+Enter \
                         cambian entre ventana y sin bordes en cualquier momento.",
                    );
                ui.end_row();

                ui.label("Teclado y ratón");
                ui.checkbox(&mut s.kbm_pc, "Controles de PC (ZIP_KBM_PC=1)").on_hover_text(
                    "W/A/S/D mueven, el ratón mira (F2 o ` lo captura; Esc lo suelta), clic izquierdo y \
                     derecho son los gatillos, Espacio salta, Mayús corre y F sube o baja del vehículo. \
                     Sin esto el teclado usa la tabla de siempre.",
                );
                ui.end_row();

                ui.label("Sensibilidad del ratón");
                ui.add_enabled_ui(s.kbm_pc, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut s.mouse_sens)
                                .range(0.1..=MOUSE_SENS_MAX)
                                .speed(0.05)
                                .fixed_decimals(2),
                        )
                        .on_hover_text("Multiplica el giro de la cámara con el ratón (ZIP_MOUSE_SENS; 2 por defecto).");
                        ui.checkbox(&mut s.mouse_invert_y, "Invertir eje Y (ZIP_MOUSE_INVERT_Y=1)");
                    });
                })
                .response
                .on_disabled_hover_text("Necesita «Controles de PC».");
                ui.end_row();

                ui.label("Funciones sin implementar");
                egui::ComboBox::from_id_salt("unimplemented")
                    .selected_text(s.unimplemented.label())
                    .show_ui(ui, |ui| {
                        for u in Unimplemented::ALL {
                            ui.selectable_value(&mut s.unimplemented, u, u.label());
                        }
                    });
                ui.end_row();

                ui.label("Nivel del log");
                egui::ComboBox::from_id_salt("log_level")
                    .selected_text(s.log_level.label())
                    .show_ui(ui, |ui| {
                        for l in LogLevel::ALL {
                            ui.selectable_value(&mut s.log_level, l, l.label());
                        }
                    });
                ui.end_row();

                ui.label("Argumentos del juego");
                ui.add(
                    egui::TextEdit::singleline(&mut s.title_args)
                        .hint_text("separados por espacios")
                        .desired_width(f32::INFINITY),
                );
                ui.end_row();

                ui.label("");
                ui.vertical(|ui| {
                    ui.checkbox(&mut s.execute, "Arrancar el juego (--execute); sin esto solo lo prepara");
                    ui.checkbox(&mut s.run_log, "Guardar el log de la ejecución en logs\\run.log")
                        .on_hover_text(
                            "El log de la ejecución anterior se conserva en logs\\run.prev.log: si el \
                             juego se cierra solo y lo vuelves a abrir, el log de esa partida sigue ahí.",
                        );
                    ui.checkbox(&mut s.stats_panel, "Mostrar el panel de estadísticas al arrancar (F3 lo oculta)")
                        .on_hover_text(
                            "FPS, gráfica de tiempo por fotograma, GPU/VRAM/RAM y CPU por núcleo \
                             en la esquina superior izquierda (ZIP_PANEL=1).",
                        );
                    ui.checkbox(&mut s.drop_log, "Registrar por qué se descartan dibujos (ZIP_DROP_LOG=1)")
                        .on_hover_text(
                            "Cada 5 s el log añade «dropped N/frame without a host pipeline: <motivo>»: \
                             pipelines que fallaron, shaders omitidos o las etapas del ray tracing apagado. \
                             Para diagnosticar; cuesta algo de rendimiento. Activa también «Guardar el log».",
                        );
                    ui.checkbox(&mut s.pso_dump, "Volcar los pipelines 0x1c8/0x218 (ZIP_DUMP_PSO)")
                        .on_hover_text(
                            "Guarda en cache\\pso-dump cada descripción distinta que el juego pasa a los \
                             métodos 0x1c8 y 0x218 (pipelines que hoy se quedan sin crear), para estudiar \
                             su formato. Hasta 4096 archivos por método, de unos KB cada uno. Son datos \
                             del juego: no los subas al repositorio.",
                        );
                    ui.checkbox(&mut s.fast, "Ajustes de rendimiento experimentales")
                        .on_hover_text(
                            "Activa dos ajustes que otros forks midieron como más rápidos y que aquí \
                             están apagados: leer la memoria del juego sin copiarla (ZIP_INPLACE=1) y \
                             12 ms por fotograma para subir texturas en vez de 250 \
                             (ZIP_TEXTURE_STAGE_MS=12; las texturas nuevas tardan algo más en verse). \
                             Ya no incluye ZIP_WC_NO_BACK, que dejaba texturas en negro. \
                             Pruébalo en una partida aparte y compara el log.",
                        );
                });
                ui.end_row();
            });
    }

    fn build_picker(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("zip.exe");
            match self.zip_exe().map(|p| display(p)) {
                None => {
                    ui.colored_label(ui.visuals().error_fg_color, "no encontrado");
                }
                Some(current) if self.builds.len() == 1 => {
                    ui.monospace(current);
                }
                Some(current) => {
                    let builds: Vec<String> = self.builds.iter().map(|b| display(b)).collect();
                    egui::ComboBox::from_id_salt("zip_exe")
                        .selected_text(current)
                        .width(ui.available_width() - 90.0)
                        .show_ui(ui, |ui| {
                            for b in builds {
                                ui.selectable_value(&mut self.settings.zip_exe, b.clone(), b);
                            }
                        });
                }
            }
            if ui.button("Buscar otra vez").clicked() {
                self.builds = find_zip_builds(&self.root);
            }
        });
    }
}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.label(if self.status.is_empty() {
                format!("Proyecto: {}", display(&self.root))
            } else {
                self.status.clone()
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Zip");
                    ui.weak(format!("versión {VERSION}"));
                });
                ui.add_space(4.0);
                self.build_picker(ui);
                ui.separator();
                self.options(ui);
                ui.separator();

                let problems = self.problems();
                for p in &problems {
                    ui.colored_label(ui.visuals().error_fg_color, format!("• {p}"));
                }
                for w in self.warnings() {
                    ui.colored_label(ui.visuals().warn_fg_color, format!("• {w}"));
                }

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let start = ui.add_enabled(
                        problems.is_empty(),
                        egui::Button::new(egui::RichText::new("▶ Iniciar").strong())
                            .min_size(egui::vec2(110.0, 30.0)),
                    );
                    if start.clicked() {
                        self.start();
                    }
                    let can_preload = self.zip_exe().is_some() && self.game_dir().is_some();
                    let preload = ui
                        .add_enabled(can_preload, egui::Button::new("⚡ Precargar shaders y pipelines"))
                        .on_hover_text(
                            "Traduce todos los shaders del juego a la caché (zip shaders) y crea \
                             los pipelines que guardaron otras ejecuciones (zip warm), para que \
                             el juego no se trabe compilándolos. Tarda unos minutos la primera \
                             vez; después solo hace lo que falte.",
                        )
                        .on_disabled_hover_text("Necesita zip.exe y el ejecutable del juego.");
                    if preload.clicked() {
                        self.preload();
                    }
                    if ui
                        .add_enabled(self.zip_exe().is_some(), egui::Button::new("Comprobar configuración"))
                        .clicked()
                    {
                        self.check_config();
                    }
                    if ui.button("Abrir carpeta logs").clicked() {
                        self.open_folder("logs");
                    }
                    if ui
                        .button("Abrir carpeta cache")
                        .on_hover_text("Shaders traducidos, pipelines e imagen preparada del juego")
                        .clicked()
                    {
                        self.open_folder("cache");
                    }
                });

                ui.add_space(6.0);
                egui::CollapsingHeader::new("Línea de comandos").show(ui, |ui| {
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
                    ui.add(
                        egui::TextEdit::multiline(&mut text.as_str())
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY),
                    );
                });

                if !self.config_output.is_empty() {
                    egui::CollapsingHeader::new("Resultado de zip config")
                        .default_open(true)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.config_output.as_str())
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                }
            });
        });
        self.save_if_changed();
    }
}

/// The workspace's version, shown in the title bar and beside the heading
/// so a report says which build it came from.
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("Zip Launcher {VERSION}"))
            .with_inner_size([680.0, 600.0])
            .with_min_inner_size([520.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Zip Launcher",
        options,
        Box::new(|_| Ok(Box::new(Launcher::new()))),
    )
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
        }
    }

    #[test]
    fn the_options_round_trip_and_missing_ones_take_defaults() {
        let s = Settings {
            game_exe: r"D:\game\title.exe".into(),
            console: Console::SeriesS,
            fsr: Fsr::Balanced,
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
                ("ZIP_PANEL", "1".to_owned()),
            ]
        );
        l.settings.fsr = Fsr::Quality;
        let env = l.run_env();
        assert!(env.contains(&("ZIP_FSR_4K", "quality".to_owned())));
        assert!(!env.iter().any(|(name, _)| *name == "ZIP_OUTPUT"));
    }

    #[test]
    fn the_run_log_is_in_the_projects_logs_folder() {
        let l = launcher(Settings::default());
        assert!(
            l.run_env()
                .contains(&("ZIP_LOG_FILE", r"C:\project\logs\run.log".to_owned()))
        );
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
        // The next one takes its place.
        std::fs::write(&log, "the run after\n").unwrap();
        keep_last_log(&logs).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "the run after\n");
        // An empty log (a run that never wrote) takes no one's place.
        std::fs::write(&log, "").unwrap();
        keep_last_log(&logs).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "the run after\n");
        std::fs::remove_dir_all(logs).unwrap();
    }

    #[test]
    fn fsr_needs_series_x_and_its_dll() {
        let l = launcher(Settings {
            fsr: Fsr::Quality,
            console: Console::SeriesS,
            ..Settings::default()
        });
        let problems = l.problems().join("\n");
        assert!(problems.contains("Series X"), "{problems}");
        assert!(problems.contains(FIDELITYFX_DLL), "{problems}");
    }

    #[test]
    fn fsr_uses_the_projects_fidelityfx_folder() {
        let root = tempfile_root();
        std::fs::create_dir_all(root.join("fidelityfx")).unwrap();
        std::fs::write(root.join("fidelityfx").join(FIDELITYFX_DLL), b"").unwrap();
        let mut l = launcher(Settings {
            fsr: Fsr::Quality,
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
    fn fsr_1080p_serves_the_titles_fidelityfx_at_1080p() {
        let mut l = launcher(Settings {
            fsr: Fsr::Fsr1080p,
            fsr_mode: FsrMode::Quality,
            output: "2560x1440".into(),
            run_log: false,
            ..Settings::default()
        });
        assert_eq!(
            l.run_env(),
            [
                ("ZIP_FSR_PC", "1".to_owned()),
                ("ZIP_UPSCALER", "7".to_owned()),
                ("ZIP_OUTPUT", "1920x1080".to_owned()),
                ("ZIP_FFX_SCALE", "0.6666667".to_owned()),
                ("ZIP_LOG", "info".to_owned()),
                ("ZIP_PANEL", "1".to_owned()),
            ]
        );
        // 2/3 of 1080p is 720p, as the title computes it.
        let scale: f32 = FSR_1080P_SCALE.parse().unwrap();
        assert_eq!([1920.0f32, 1080.0].map(|v| (v * scale) as u32), [1280, 720]);
        assert_eq!(l.warnings().len(), 1);
        // Series S: FidelityFX's own scale is already 2/3; no 4K preset's limit.
        l.settings.console = Console::SeriesS;
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_FFX_SCALE"));
        assert!(l.warnings().is_empty());
        assert!(!l.problems().iter().any(|p| p.contains("Series X")));
        assert!(l.problems().iter().any(|p| p.contains(FIDELITYFX_DLL)));
    }

    #[test]
    fn fsr_1080p_is_balanced_by_default_on_both_consoles() {
        let mut l = launcher(Settings {
            fsr: Fsr::Fsr1080p,
            console: Console::SeriesS,
            ..Settings::default()
        });
        assert_eq!(l.settings.fsr_mode, FsrMode::Balanced);
        let scale = |l: &Launcher| {
            l.run_env()
                .into_iter()
                .find(|(name, _)| *name == "ZIP_FFX_SCALE")
                .map(|(_, v)| v)
        };
        assert_eq!(scale(&l).as_deref(), Some("0.5882353"));
        assert!(l.warnings().iter().any(|w| w.contains("Equilibrado")));
        l.settings.console = Console::SeriesX;
        assert_eq!(scale(&l).as_deref(), Some("0.5882353"));
        // AMD's Balanced ratio, and above the 0.5 that crashed.
        let s: f32 = FSR_1080P_BALANCED_SCALE.parse().unwrap();
        assert!((1.0 / s - 1.7).abs() < 1e-4 && s > 0.5);
        // Kept by name; a file without it takes Balanced.
        let text = toml::to_string_pretty(&l.settings).unwrap();
        assert!(text.contains("fsr_mode = \"balanced\""), "{text}");
        assert_eq!(toml::from_str::<Settings>("fsr = \"1080p\"").unwrap().fsr_mode, FsrMode::Balanced);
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
        assert_eq!(bound(0.35000002).as_deref(), Some("0.35"));
        assert_eq!(bound(2.0).as_deref(), Some("2"));
        assert_eq!(bound(0.0), None);
        assert_eq!(bound(f32::NAN), None);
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
    fn the_experimental_speed_switches_go_together_and_only_when_asked() {
        let mut l = launcher(Settings::default());
        for (name, _) in FAST_VARS {
            assert!(MANAGED_VARS.contains(&name), "{name}");
            assert!(!l.run_env().iter().any(|(n, _)| *n == name), "{name}");
        }
        l.settings.fast = true;
        let env = l.run_env();
        for (name, value) in FAST_VARS {
            assert!(env.contains(&(name, value.to_owned())), "{name}");
        }
    }

    /// `ZIP_WC_NO_BACK` left textures the GPU writes black: the speed
    /// switches never set it, and one left in the environment is taken out.
    #[test]
    fn the_speed_switches_leave_shader_writes_copied_back() {
        let mut l = launcher(Settings { fast: true, ..Settings::default() });
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_WC_NO_BACK"));
        assert!(MANAGED_VARS.contains(&"ZIP_WC_NO_BACK"));
        l.settings.fast = false;
        assert!(!l.run_env().iter().any(|(name, _)| *name == "ZIP_WC_NO_BACK"));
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
    fn the_1080p_option_is_kept_by_name() {
        let s = Settings {
            fsr: Fsr::Fsr1080p,
            ..Settings::default()
        };
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(text.contains("fsr = \"1080p\""), "{text}");
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
    }

    #[test]
    fn the_preload_translates_the_games_shaders_then_warms_the_pipelines() {
        let l = launcher(Settings {
            log_level: LogLevel::Debug,
            ..Settings::default()
        });
        assert_eq!(
            l.preload_line(Path::new(r"C:\zip\zip.exe"), Path::new(r"D:\my game")),
            r#"C:\zip\zip.exe shaders "D:\my game" & C:\zip\zip.exe warm"#
        );
        // (No log file: it would replace the run's.)
        assert_eq!(l.preload_env(), [("ZIP_LOG", "debug".to_owned())]);
    }

    #[test]
    fn frame_generation_rides_on_fsr() {
        // (A folder of its own: tests run on several threads at once.)
        let root = std::env::temp_dir()
            .join(format!("zip-launcher-framegen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("fidelityfx");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FIDELITYFX_DLL), b"").unwrap();
        let mut l = launcher(Settings {
            fsr: Fsr::Fsr1080p,
            console: Console::SeriesS,
            frame_gen: FrameGen::Fsr4,
            ..Settings::default()
        });
        l.root = root.clone();
        let framegen = |l: &Launcher| {
            l.run_env()
                .into_iter()
                .find(|(name, _)| *name == "ZIP_FIDELITYFX_FRAMEGEN")
                .map(|(_, v)| v)
        };
        assert_eq!(framegen(&l).as_deref(), Some("4"));
        // Without its DLL it does not start; with it, it does.
        assert!(l.problems().iter().any(|p| p.contains(FRAMEGEN_DLL)));
        std::fs::write(dir.join(FRAMEGEN_DLL), b"").unwrap();
        assert!(!l.problems().iter().any(|p| p.contains(FRAMEGEN_DLL)));
        l.settings.frame_gen = FrameGen::Fsr3;
        assert_eq!(framegen(&l).as_deref(), Some("1"));
        // Without FSR it is not applied, and does not stop the run.
        l.settings.fsr = Fsr::Off;
        assert_eq!(framegen(&l), None);
        std::fs::remove_file(dir.join(FRAMEGEN_DLL)).unwrap();
        assert!(!l.problems().iter().any(|p| p.contains("Frame Generation")));
        std::fs::remove_dir_all(root).unwrap();
        // Kept by name.
        let s = Settings {
            frame_gen: FrameGen::Fsr4,
            ..Settings::default()
        };
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(text.contains("frame_gen = \"fsr4\""), "{text}");
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
    }

    /// FSR 3.1 is asked for only when chosen and with an FSR option; one
    /// left in the environment is taken out otherwise.
    #[test]
    fn the_fsr_version_is_set_only_when_chosen() {
        let version = |l: &Launcher| {
            l.run_env()
                .into_iter()
                .find(|(name, _)| *name == "ZIP_FSR_VERSION")
                .map(|(_, v)| v)
        };
        let mut l = launcher(Settings {
            fsr: Fsr::Fsr1080p,
            ..Settings::default()
        });
        assert_eq!(version(&l), None, "4.1.2 where offered, as before");
        assert!(MANAGED_VARS.contains(&"ZIP_FSR_VERSION"));
        l.settings.fsr_version = FsrVersion::Fsr3;
        assert_eq!(version(&l).as_deref(), Some("3"));
        // The 4K presets load the same upscaler.
        l.settings.fsr = Fsr::Balanced;
        assert_eq!(version(&l).as_deref(), Some("3"));
        // Without FSR no upscaler of the PC is loaded.
        l.settings.fsr = Fsr::Off;
        assert_eq!(version(&l), None);
        // Kept by name, and a file from before it reads as automatic.
        let s = Settings {
            fsr_version: FsrVersion::Fsr3,
            ..Settings::default()
        };
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(text.contains("fsr_version = \"fsr3\""), "{text}");
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
        assert_eq!(toml::from_str::<Settings>("fsr = \"1080p\"").unwrap().fsr_version, FsrVersion::Auto);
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
        assert_eq!(l.run_env(), [("ZIP_LOG", "info".to_owned()), ("ZIP_PANEL", "1".to_owned())]);
    }

    #[test]
    fn arguments_with_spaces_are_quoted() {
        assert_eq!(quote(r"D:\my game\t.exe"), r#""D:\my game\t.exe""#);
        assert_eq!(quote("--execute"), "--execute");
        assert_eq!(quote(""), "\"\"");
    }
}
