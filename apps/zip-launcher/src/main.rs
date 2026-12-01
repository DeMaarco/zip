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
/// The PC upscaler `ZIP_FSR_4K` needs, in the FidelityFX folder.
const FIDELITYFX_DLL: &str = "amd_fidelityfx_upscaler_dx12.dll";
/// The output sizes the title has a display mode for
/// (`zip_loader::resolution::MODES`).
const MODES: [&str; 5] = ["1280x720", "1664x936", "1920x1080", "2560x1440", "3840x2160"];
/// The variables the launcher sets; the ones it leaves unset are removed,
/// so that one left in the environment does not change the run.
const MANAGED_VARS: [&str; 5] = [
    "ZIP_OUTPUT",
    "ZIP_FSR_4K",
    "ZIP_FIDELITYFX_DIR",
    "ZIP_LOG_FILE",
    "ZIP_LOG",
];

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
}

impl Fsr {
    const ALL: [Self; 4] = [Self::Off, Self::Quality, Self::Balanced, Self::Performance];

    /// `ZIP_FSR_4K`'s value; `None` when off.
    fn value(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Quality => Some("quality"),
            Self::Balanced => Some("balanced"),
            Self::Performance => Some("performance"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Desactivado",
            Self::Quality => "Calidad (2560x1440 a 4K)",
            Self::Balanced => "Equilibrado (2258x1270 a 4K)",
            Self::Performance => "Rendimiento (1920x1080 a 4K)",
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
    /// `ZIP_FIDELITYFX_DIR`: the folder with [`FIDELITYFX_DLL`].
    fidelityfx_dir: String,
    /// `ZIP_LOG_FILE=<root>\logs\run.log` (crash reports then go to
    /// `logs\run-crashes.log`).
    run_log: bool,
    log_level: LogLevel,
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
            fidelityfx_dir: String::new(),
            run_log: true,
            log_level: LogLevel::default(),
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

    /// The project's FidelityFX folder, which `zip` uses when none is set.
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
            if s.console != Console::SeriesX {
                problems.push("FSR 4K solo funciona en modo Series X.".into());
            }
            let dir = s.fidelityfx_dir.trim();
            if dir.is_empty() {
                if !self.project_fidelityfx().join(FIDELITYFX_DLL).is_file() {
                    problems.push(format!(
                        "FSR 4K necesita {FIDELITYFX_DLL}: ejecuta `cargo xtask fidelityfx` \
                         (la deja en la carpeta fidelityfx del proyecto) o elige su carpeta."
                    ));
                }
            } else if !Path::new(dir).join(FIDELITYFX_DLL).is_file() {
                problems.push(format!("La carpeta de FidelityFX no tiene {FIDELITYFX_DLL}."));
            }
        }
        problems
    }

    /// What may go wrong but does not stop a run.
    fn warnings(&self) -> Vec<String> {
        let s = &self.settings;
        let mut warnings = Vec::new();
        if s.console == Console::SeriesS && !s.output.is_empty() && s.output != "1920x1080" {
            warnings.push(
                "En Series S el juego usa su propio FidelityFX, que solo admite salida 1920x1080: \
                 con otra resolución se cierra al poco (el crash de división por cero del log de VIctory)."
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
        match s.fsr.value() {
            Some(preset) => env.push(("ZIP_FSR_4K", preset.to_owned())),
            // (With FSR the output is 4K and `ZIP_OUTPUT` is not applied.)
            None if !s.output.is_empty() => env.push(("ZIP_OUTPUT", s.output.clone())),
            None => {}
        }
        if !s.fidelityfx_dir.trim().is_empty() {
            env.push(("ZIP_FIDELITYFX_DIR", s.fidelityfx_dir.trim().to_owned()));
        }
        if s.run_log {
            env.push((
                "ZIP_LOG_FILE",
                display(&self.logs_dir().join("run.log")),
            ));
        }
        env.push(("ZIP_LOG", s.log_level.value().to_owned()));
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
        if self.settings.run_log
            && let Err(e) = std::fs::create_dir_all(self.logs_dir())
        {
            self.status = format!("No se pudo crear la carpeta logs: {e}");
            return;
        }
        let line = std::iter::once(display(&zip))
            .chain(self.run_args())
            .map(|a| quote(&a))
            .collect::<Vec<_>>()
            .join(" ");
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
        self.apply_env(&mut command);
        self.status = match command.spawn() {
            Ok(_) => format!("Iniciado: {line}"),
            Err(e) => format!("No se pudo iniciar zip: {e}"),
        };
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
                    let shown = if s.fsr != Fsr::Off {
                        "3840x2160 (la fija FSR 4K)"
                    } else if s.output.is_empty() {
                        "La del juego"
                    } else {
                        s.output.as_str()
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

                ui.label("FSR 4K (upscaler de PC)");
                egui::ComboBox::from_id_salt("fsr")
                    .selected_text(s.fsr.label())
                    .show_ui(ui, |ui| {
                        for f in Fsr::ALL {
                            ui.selectable_value(&mut s.fsr, f, f.label());
                        }
                    });
                ui.end_row();

                ui.label("Carpeta de FidelityFX");
                ui.horizontal(|ui| {
                    if ui.button("Examinar…").clicked() {
                        let mut dialog = rfd::FileDialog::new()
                            .set_title(format!("Carpeta con {FIDELITYFX_DLL}"));
                        if Path::new(s.fidelityfx_dir.trim()).is_dir() {
                            dialog = dialog.set_directory(s.fidelityfx_dir.trim());
                        }
                        if let Some(dir) = dialog.pick_folder() {
                            s.fidelityfx_dir = display(&dir);
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut s.fidelityfx_dir)
                            .hint_text("vacío: la carpeta fidelityfx del proyecto")
                            .desired_width(f32::INFINITY),
                    );
                });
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
                    ui.checkbox(&mut s.run_log, "Guardar el log de la ejecución en logs\\run.log");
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
                ui.heading("Zip");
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
                ui.horizontal(|ui| {
                    let start = ui.add_enabled(
                        problems.is_empty(),
                        egui::Button::new(egui::RichText::new("▶ Iniciar").strong())
                            .min_size(egui::vec2(110.0, 30.0)),
                    );
                    if start.clicked() {
                        self.start();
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

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zip Launcher")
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
        assert!(partial.execute && partial.run_log);
        assert_eq!(partial.console, Console::SeriesX);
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
            fidelityfx_dir: r"D:\ffx".into(),
            run_log: false,
            ..Settings::default()
        });
        assert_eq!(
            l.run_env(),
            [
                ("ZIP_OUTPUT", "2560x1440".to_owned()),
                ("ZIP_FIDELITYFX_DIR", r"D:\ffx".to_owned()),
                ("ZIP_LOG", "info".to_owned()),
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
    fn an_empty_fidelityfx_folder_is_the_projects() {
        let root = tempfile_root();
        std::fs::create_dir_all(root.join("fidelityfx")).unwrap();
        std::fs::write(root.join("fidelityfx").join(FIDELITYFX_DLL), b"").unwrap();
        let mut l = launcher(Settings {
            fsr: Fsr::Quality,
            ..Settings::default()
        });
        l.root = root.clone();
        assert!(!l.problems().iter().any(|p| p.contains(FIDELITYFX_DLL)));
        // (Left unset for zip, which falls back to the same folder.)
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
    fn arguments_with_spaces_are_quoted() {
        assert_eq!(quote(r"D:\my game\t.exe"), r#""D:\my game\t.exe""#);
        assert_eq!(quote("--execute"), "--execute");
        assert_eq!(quote(""), "\"\"");
    }
}
