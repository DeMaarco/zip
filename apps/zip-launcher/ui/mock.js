// A stand-in for the launcher's commands, for looking at the window in a
// plain browser (open ui/index.html). Inside the launcher it does nothing.

"use strict";

if (!window.__TAURI__) {
  const choice = (value, label, disabled = null) => ({ value, label, disabled });
  const settings = {
    game_exe: "D:\\Games\\Title\\Title.exe", console: "series-x", unimplemented: "trap", execute: true,
    output: "2560x1440", fsr_version: "fsr4", fsr_quality: "quality", frame_gen: false, frame_gen_version: "fsr3",
    run_log: true, send_logs: false, install_id: "", log_level: "info", stats_panel: true, ambient: false, ambient_air: 0, ambient_reflect: 0, ray_tracing: false, compute_parts: false,
    drop_log: false, inplace_probe: false, pso_dump: false, borderless: true, kbm_pc: true, mouse_sens: 2, mouse_invert_y: false,
    frame_cap: "fps60", title_args: "", zip_exe: "", shader_count: 4536,
  };
  let preload = null;
  let run = null;
  let cache = "missing";
  let status = "";
  const started = () => Date.now();

  function progress() {
    if (!preload) return null;
    const t = Date.now() - preload.at;
    const p = {
      phase: "shaders", shaders: 0, shaders_expected: 4536, shader_failures: 0, pipelines: 0,
      pipelines_total: 0, pipeline_failures: 0, pipelines_known: false, elapsed_ms: t,
      step_elapsed_ms: t, message: "", lines: [],
    };
    if (preload.cancelled) return { ...p, phase: "cancelled", shaders: Math.min(4536, Math.floor(t / 2)) };
    const shaderMs = 9000;
    if (t < shaderMs) {
      p.shaders = Math.floor((t / shaderMs) * 4536);
      for (let n = 50; n <= p.shaders; n += 50) p.lines.push(`${n} shaders in the cache, ${Math.round((n / 4536) * 9)} s`);
      return p;
    }
    p.shaders = 4536;
    p.shader_failures = 3;
    p.lines.push("4536 shaders in the cache, 3 do not translate, 9 s");
    p.lines.push("1796 pipelines known, 0 made before, 0 bad; 1796 to make, 10 processes");
    p.pipelines_known = true;
    p.pipelines_total = 1796;
    p.step_elapsed_ms = t - shaderMs;
    const pipeMs = 7000;
    if (t < shaderMs + pipeMs) {
      p.phase = "pipelines";
      p.pipelines = Math.floor(((t - shaderMs) / pipeMs) * 1796);
      return p;
    }
    cache = "ready";
    return { ...p, phase: "done", pipelines: 1796 };
  }

  function view() {
    const problems = [];
    if (cache !== "ready") problems.push("Los shaders del juego no están en la caché: pulsa «Precargar shaders» y espera a que termine.");
    const warnings = settings.frame_cap === "uncapped" ? ["Sin límite de fotogramas cambia las lecturas que hace el juego de su propia tasa."] : [];
    const r = run && {
      running: !run.ended, elapsed_ms: Date.now() - run.at, ended: run.ended,
      console: "zip 0.2.0\nbinding Title.exe…\ndevice: AMD Radeon RX 7700 XT\n",
    };
    return {
      version: "0.2.0", root: "C:\\zip", settings: { ...settings },
      builds: ["C:\\zip\\target\\release\\zip.exe", "C:\\zip\\target\\diag\\zip.exe"],
      zip_exe: settings.zip_exe || "C:\\zip\\target\\release\\zip.exe",
      game_name: settings.game_exe.split("\\").pop().replace(/\.exe$/i, ""),
      problems, warnings, status, status_bad: false,
      cache: cache === "ready" ? { state: "ready", text: "4536 shaders en caché", entries: 4536 } : { state: "missing", text: problems[0] || "", entries: 0 },
      bar: { state: "on", text: "Resizable BAR activo", detail: "AMD Radeon RX 7700 XT: zip escribe directamente en la memoria de la tarjeta." },
      clearing: false, can_preload: true, preload: progress(), run: r,
      command_line: `$env:ZIP_LOG = "info"\n& "C:\\zip\\target\\release\\zip.exe" run "${settings.game_exe}" --console ${settings.console} --unimplemented trap --execute`,
      config_output: "", send_log_available: true,
      choices: {
        console: [choice("series-x", "Xbox Series X"), choice("series-s", "Xbox Series S")],
        unimplemented: [choice("trap", "Detener (trap)"), choice("zero", "Devolver 0 (zero)")],
        output: [choice("", "La del juego"), ...["1280x720", "1664x936", "1920x1080", "2560x1440", "3840x2160"].map((m) => choice(m, m.replace("x", " × ")))],
        fsr_version: [choice("off", "No usar"), choice("fsr4", "FSR 4"), choice("fsr3", "FSR 3.1")],
        fsr_quality: [choice("quality", "Calidad (67 %)"), choice("balanced", "Equilibrado (59 %)"),
          choice("performance", "Rendimiento (50 %)", "Solo a 3840x2160 en modo Series X."), choice("ultra-performance", "Ultra rendimiento (33 %)", "zip todavía no admite la escala 1/3.")],
        frame_gen_version: [choice("fsr3", "FSR 3"), choice("fsr4", "FSR 4")],
        log_level: [choice("warn", "Solo avisos (warn)"), choice("info", "Normal (info)"), choice("debug", "Detallado (debug)")],
        frame_cap: ["game", "fps30", "fps40", "fps60", "uncapped"].map((v) => choice(v, v)),
        mouse_sens_max: 10,
        ambient_bound_max: 8,
      },
    };
  }

  window.zipMock = {
    async invoke(command, args) {
      switch (command) {
        case "set_settings": Object.assign(settings, args.settings); break;
        case "preload": preload = { at: started() }; break;
        case "cancel_preload": if (preload) preload.cancelled = true; break;
        case "dismiss_preload": preload = null; break;
        case "start": run = { at: started(), ended: null }; status = "En marcha"; break;
        case "stop": if (run) run.ended = "código 1 (0x00000001)"; break;
        case "cache_size": return { bytes: 2.4 * 1024 ** 3, files: 9120 };
        case "clear_cache": cache = "missing"; status = "Caché borrada: 2,4 GB liberados."; break;
      }
      return view();
    },
  };
}
