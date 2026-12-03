//! `zip-launcher`: a window with the basic run options that starts
//! `zip run` with them, and preloads the game's shaders with a loading
//! screen in place of a console.
//!
//! It works from wherever the project is: the source tree is the first
//! folder above the launcher with the `.zip-root` marker (`cargo xtask
//! build` puts `zip-launcher.exe` in it), and `zip.exe` is looked for beside
//! the launcher and in that tree's `target\release` and `target\diag`. The
//! options are kept in `zip-launcher.toml` beside it (git-ignored: it holds
//! paths to your files).
//!
//! The window is a Tauri webview (`ui/`, plain HTML, CSS and JavaScript,
//! no build step); everything it shows comes from [`launcher::Launcher`]
//! through the commands below.

#![windows_subsystem = "windows"]

use std::sync::{Mutex, MutexGuard};

use tauri::{Manager, State};

mod launcher;
mod preload;
mod send_log;
mod session;

use launcher::{Launcher, Settings, View};

struct App(Mutex<Launcher>);

impl App {
    fn lock(&self) -> MutexGuard<'_, Launcher> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The window's view after `change`.
    fn with(&self, change: impl FnOnce(&mut Launcher)) -> View {
        let mut l = self.lock();
        change(&mut l);
        l.follow();
        l.view()
    }
}

#[tauri::command]
fn state(app: State<'_, App>) -> View {
    app.with(|_| {})
}

#[tauri::command]
fn set_settings(app: State<'_, App>, settings: Settings) -> View {
    app.with(|l| l.set_settings(settings))
}

/// The file dialog for the game's executable (on a thread of the async
/// runtime, so the window keeps drawing behind it).
#[tauri::command]
async fn pick_game(app: State<'_, App>, window: tauri::WebviewWindow) -> Result<View, String> {
    let current = app.lock().game_exe().to_owned();
    let mut dialog = rfd::FileDialog::new()
        .set_title("Ejecutable del juego")
        .add_filter("Ejecutable", &["exe"])
        .set_parent(&window);
    if let Some(dir) = std::path::Path::new(&current).parent()
        && dir.is_dir()
    {
        dialog = dialog.set_directory(dir);
    }
    let picked = dialog.pick_file();
    Ok(app.with(|l| {
        if let Some(file) = picked {
            l.set_game_exe(&file);
        }
    }))
}

#[tauri::command]
fn rescan_builds(app: State<'_, App>) -> View {
    app.with(Launcher::rescan_builds)
}

#[tauri::command]
fn start(app: State<'_, App>) -> View {
    app.with(Launcher::start)
}

#[tauri::command]
fn stop(app: State<'_, App>) -> View {
    app.with(Launcher::stop)
}

#[tauri::command]
fn preload(app: State<'_, App>) -> View {
    app.with(Launcher::preload)
}

#[tauri::command]
fn cancel_preload(app: State<'_, App>) -> View {
    app.with(Launcher::cancel_preload)
}

#[tauri::command]
fn dismiss_preload(app: State<'_, App>) -> View {
    app.with(Launcher::dismiss_preload)
}

/// `zip config`, run with no lock held (it opens the card: a moment).
#[tauri::command]
async fn check_config(app: State<'_, App>) -> Result<View, String> {
    let Some(command) = app.lock().config_command() else {
        return Ok(app.with(|_| {}));
    };
    let text = Launcher::run_config(command);
    Ok(app.with(|l| l.set_config_output(text)))
}

#[tauri::command]
fn open_folder(app: State<'_, App>, name: String) -> View {
    app.with(|l| {
        if matches!(name.as_str(), "logs" | "cache") {
            l.open_folder(&name);
        }
    })
}

/// What a clearing of the cache takes away, for its confirmation.
#[derive(serde::Serialize)]
struct CacheSize {
    bytes: u64,
    files: u64,
}

#[tauri::command]
async fn cache_size(app: State<'_, App>) -> Result<CacheSize, String> {
    let dir = app.lock().root.join("cache");
    let (bytes, files) = launcher::cache_to_clear(&dir);
    Ok(CacheSize { bytes, files })
}

#[tauri::command]
fn clear_cache(app: State<'_, App>) -> View {
    app.with(Launcher::clear_cache)
}

fn main() {
    if std::env::args().any(|arg| arg == send_log::SEND_ARG) {
        launcher::send_run_log();
        return;
    }
    tauri::Builder::default()
        .manage(App(Mutex::new(Launcher::new())))
        .invoke_handler(tauri::generate_handler![
            state,
            set_settings,
            pick_game,
            rescan_builds,
            start,
            stop,
            preload,
            cancel_preload,
            dismiss_preload,
            check_config,
            open_folder,
            cache_size,
            clear_cache,
        ])
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title(&format!("zip {}", env!("CARGO_PKG_VERSION")));
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // A preload does not outlive its window: its processes write to
            // pipes nobody would read.
            if let tauri::WindowEvent::Destroyed = event {
                window.state::<App>().lock().cancel_preload();
            }
        })
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            let _ = rfd::MessageDialog::new()
                .set_title("zip")
                .set_description(format!("No se pudo abrir la ventana: {e}"))
                .show();
        });
}
