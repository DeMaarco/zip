// zip launcher's window. Everything it shows comes from the launcher's
// `state` command (a whole view, polled); every change goes back as a
// command that answers with the view after it.

"use strict";

const tauri = window.__TAURI__;
const invoke = tauri ? tauri.core.invoke : window.zipMock.invoke;

const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};
const num = new Intl.NumberFormat("es-ES");

// ── The options, as the window lays them out ─────────────────────────

const short = {
  fsr_version: { off: "No", fsr4: "FSR 4", fsr3: "FSR 3.1" },
  fsr_quality: { quality: "Calidad", balanced: "Equilibrado", performance: "Rendimiento", "ultra-performance": "Ultra" },
  frame_gen_version: { fsr3: "FSR 3", fsr4: "FSR 4 · ML" },
  frame_cap: { game: "Del juego", fps30: "30", fps40: "40", fps60: "60", uncapped: "Sin límite" },
  console: { "series-x": "Series X", "series-s": "Series S" },
  unimplemented: { trap: "Detener", zero: "Devolver 0" },
};

const fsrOn = (s) => s.fsr_version !== "off";

const SECTIONS = [
  {
    id: "juego", title: "Juego", rows: [
      { key: "console", type: "seg", label: "Consola", desc: "La consola que zip imita: cambia la resolución y la memoria que ve el juego." },
      { key: "title_args", type: "text", label: "Argumentos del juego", placeholder: "separados por espacios" },
      { key: "execute", type: "toggle", label: "Arrancar el juego", desc: "Sin esto zip solo lo prepara y se detiene.", env: "--execute" },
    ],
  },
  {
    id: "imagen", title: "Imagen", rows: [
      { key: "output", type: "select", label: "Resolución de salida", env: "ZIP_OUTPUT" },
      {
        key: "fsr_version", type: "seg", label: "FSR",
        desc: "El juego pide su FSR 3.1 diga lo que diga su menú; zip lo sirve con el FSR 4.1.2 del PC si la tarjeta lo admite, y si no con FSR 3.1. El panel F3 dice cuál se usa.",
        env: "ZIP_FSR_VERSION",
      },
      {
        key: "fsr_quality", type: "seg", label: "Nivel de FSR", when: fsrOn, why: "Necesita FSR.",
        desc: "Cuánto más pequeña que la salida se dibuja la imagen: 67 %, 59 %, 50 % o 33 %.",
      },
      {
        key: "frame_gen", type: "toggle", label: "Frame Generation", when: fsrOn, why: "Necesita FSR.",
        desc: "Un fotograma generado entre cada dos escalados por FSR.", env: "ZIP_FIDELITYFX_FRAMEGEN",
      },
      {
        key: "frame_gen_version", type: "seg", label: "Versión de Frame Generation",
        when: (s) => fsrOn(s) && s.frame_gen, why: "Necesita FSR y Frame Generation.",
        desc: "FSR 4 es experimental; si la tarjeta no lo admite se usa FSR 3.",
      },
    ],
  },
  {
    id: "ventana", title: "Ventana y controles", rows: [
      {
        key: "frame_cap", type: "seg", label: "Límite de fotogramas",
        desc: "El ritmo al que zip empieza cada fotograma, y la tasa que se le da al juego en lugar de la suya.",
        env: "ZIP_FRAME_INTERVAL_MS",
      },
      {
        key: "borderless", type: "toggle", label: "Pantalla completa sin bordes",
        desc: "F11 o Alt+Enter cambian entre ventana y sin bordes en cualquier momento.", env: "ZIP_WINDOW_MODE",
      },
      {
        key: "kbm_pc", type: "toggle", label: "Controles de PC",
        desc: "WASD mueve, el ratón mira (F2 lo captura, Esc lo suelta), clic izquierdo y derecho son los gatillos, Espacio salta, Mayús corre y F sube o baja del vehículo.",
        env: "ZIP_KBM_PC",
      },
      { key: "mouse_sens", type: "range", label: "Sensibilidad del ratón", when: (s) => s.kbm_pc, why: "Necesita «Controles de PC».", env: "ZIP_MOUSE_SENS" },
      { key: "mouse_invert_y", type: "toggle", label: "Invertir eje Y", when: (s) => s.kbm_pc, why: "Necesita «Controles de PC».", env: "ZIP_MOUSE_INVERT_Y" },
    ],
  },
  {
    id: "luz", title: "Luz indirecta", rows: [
      {
        key: "ambient", type: "toggle", label: "Estimar la luz indirecta",
        desc: "Sin ray tracing los rayos del juego no encuentran nada: los interiores quedan negros, la imagen sale a bloques donde las sondas no tienen datos y el aire solo lleva la luz del cielo. Esto la estima a partir de lo que se ve en pantalla.",
        env: "ZIP_AMBIENT",
      },
      { key: "ambient_air", type: "range", min: 0, max: (v) => v.choices.ambient_bound_max, label: "Límite de la neblina", desc: "Lo más que dispersa el aire, en múltiplos de la luz de alrededor. 0: lo del juego.", when: (s) => s.ambient, why: "Necesita «Estimar la luz indirecta».", env: "ZIP_AMBIENT_AIR" },
      { key: "ambient_reflect", type: "range", min: 0, max: (v) => v.choices.ambient_bound_max, label: "Límite de reflejos del cielo", desc: "Lo más que trae un reflejo que no encontró nada, en múltiplos de la luz de alrededor. 0: lo del juego.", when: (s) => s.ambient, why: "Necesita «Estimar la luz indirecta».", env: "ZIP_AMBIENT_REFLECT" },
    ],
  },
  {
    id: "rt", title: "Ray tracing", tag: "Experimental", rows: [
      {
        key: "ray_tracing", type: "toggle", label: "Ray tracing del juego",
        desc: "Construye las estructuras de ray tracing para que sus rayos encuentren algo: luz indirecta, reflejos, sombras. Si alguno de sus programas no se puede crear, se queda apagado en esa partida (lo dice el log).",
        env: "ZIP_BVH_BUILDER",
      },
    ],
  },
  {
    id: "computo", title: "Pipelines de cómputo", tag: "Experimental", rows: [
      {
        key: "compute_parts", type: "toggle", label: "Crear los pipelines de cómputo 0x218",
        desc: "El juego crea así la mayoría de sus pipelines de cómputo; apagado, se queda sin ellos. Todavía no se traducen todos sus programas, así que la imagen puede salir rota o negra. El log dice cuántos se crean y cuáles fallan.",
        env: "ZIP_COMPUTE_PARTS",
      },
    ],
  },
  {
    id: "diag", title: "Registro y diagnóstico", rows: [
      { key: "run_log", type: "toggle", label: "Guardar el log de la partida", desc: "En logs\\run.log; se conservan los de las 9 partidas anteriores (run.prev.log, run.prev2.log…).", env: "ZIP_LOG_FILE" },
      {
        key: "send_logs", type: "toggle", label: "Enviar el log al terminar", when: (s) => s.run_log, why: "Necesita «Guardar el log».",
        desc: "Al cerrarse el juego se envía logs\\run.log al proyecto para estudiar el rendimiento, sin las rutas de tu usuario, del juego ni del proyecto, con un número aleatorio de esta instalación.",
        only: (v) => v.send_log_available,
      },
      { key: "log_level", type: "select", label: "Nivel del log", env: "ZIP_LOG" },
      { key: "stats_panel", type: "toggle", label: "Panel de estadísticas al arrancar", desc: "FPS, tiempos por fotograma, CPU, VRAM y sensores. F3 cambia de vista.", env: "ZIP_PANEL" },
      { key: "unimplemented", type: "seg", label: "Funciones sin implementar", desc: "Qué hace zip cuando el juego llama a algo que todavía no tiene." },
      { key: "drop_log", type: "toggle", label: "Registrar dibujos descartados", desc: "Cada 5 s el log dice por qué se descartaron dibujos. Cuesta algo de rendimiento.", env: "ZIP_DROP_LOG" },
      { key: "inplace_probe", type: "toggle", label: "Sondear memoria sin copia", desc: "Al arrancar comprueba si la tarjeta abre la memoria del juego sin copiarla, y a los 30 y 150 s dice qué memoria se podría abrir. Juega al menos 3 minutos.", env: "ZIP_INPLACE_PROBE" },
      { key: "pso_dump", type: "toggle", label: "Volcar los pipelines 0x1c8 / 0x218", desc: "En cache\\pso-dump, para estudiar su formato. Son datos del juego: no los subas al repositorio.", env: "ZIP_DUMP_PSO" },
    ],
  },
  { id: "avanzado", title: "Avanzado", rows: [{ type: "advanced" }] },
];

// ── State ────────────────────────────────────────────────────────────

let view = null;
let editSeq = 0;
const controls = []; // { row, render(view) }
let lastStatus = "";
let toastTimer = 0;
let detailsOpen = false;
let outputOpen = false;

async function call(command, args) {
  try {
    const seq = editSeq;
    const next = await invoke(command, args);
    // (A poll that left before the last change came back after it: its
    // options are older than what is on screen.)
    if (command === "state" && seq !== editSeq) return;
    apply(next);
  } catch (e) {
    showToast(String(e), true);
  }
}

function change(key, value) {
  view.settings[key] = value;
  editSeq++;
  render();
  call("set_settings", { settings: view.settings });
}

// ── Building the options ─────────────────────────────────────────────

function build() {
  const content = $("content");
  const nav = $("nav");
  for (const section of SECTIONS) {
    const sec = el("section", "section");
    sec.id = section.id;
    const title = el("div", "section-title", section.title);
    if (section.tag) title.append(el("span", "tag", section.tag));
    sec.append(title);
    for (const row of section.rows) sec.append(buildRow(row));
    content.append(sec);

    const a = el("a", null, section.title);
    a.href = "#" + section.id;
    a.dataset.target = section.id;
    a.addEventListener("click", (e) => {
      e.preventDefault();
      $(section.id).scrollIntoView({ behavior: "smooth", block: "start" });
    });
    nav.append(a);
  }
  content.addEventListener("scroll", spy, { passive: true });
  spy();
}

function buildRow(def) {
  if (def.type === "advanced") return buildAdvanced();
  const row = el("div", "row");
  const text = el("div");
  const label = el("div", "label", def.label);
  text.append(label);
  if (def.desc || def.env) {
    const desc = el("div", "desc", def.desc || "");
    if (def.env) desc.append(el("span", def.desc ? "env" : "env bare", def.env));
    text.append(desc);
  }
  const control = el("div", "control");
  row.append(text, control);

  let renderControl;
  switch (def.type) {
    case "toggle": {
      const t = el("button", "toggle");
      t.setAttribute("role", "switch");
      t.setAttribute("aria-label", def.label);
      t.addEventListener("click", () => change(def.key, !view.settings[def.key]));
      control.append(t);
      renderControl = (v) => {
        const on = !!v.settings[def.key];
        t.classList.toggle("on", on);
        t.setAttribute("aria-checked", on);
      };
      break;
    }
    case "seg": {
      const seg = el("div", "seg");
      control.append(seg);
      let built = "";
      renderControl = (v) => {
        const list = v.choices[def.key];
        const sig = JSON.stringify(list);
        if (sig !== built) {
          built = sig;
          seg.replaceChildren(...list.map((c) => {
            const b = el("button", null, (short[def.key] || {})[c.value] || c.label);
            b.dataset.value = c.value;
            b.title = c.disabled || c.label;
            b.disabled = !!c.disabled;
            b.addEventListener("click", () => change(def.key, c.value));
            return b;
          }));
        }
        for (const b of seg.children) b.classList.toggle("on", b.dataset.value === v.settings[def.key]);
      };
      break;
    }
    case "select": {
      const s = el("select");
      s.setAttribute("aria-label", def.label);
      s.addEventListener("change", () => change(def.key, s.value));
      control.append(s);
      let built = "";
      renderControl = (v) => {
        const list = v.choices[def.key];
        const sig = JSON.stringify(list);
        if (sig !== built) {
          built = sig;
          s.replaceChildren(...list.map((c) => {
            const o = el("option", null, c.label);
            o.value = c.value;
            o.disabled = !!c.disabled;
            return o;
          }));
        }
        if (document.activeElement !== s) s.value = v.settings[def.key];
      };
      break;
    }
    case "text": {
      const input = el("input");
      input.type = "text";
      input.placeholder = def.placeholder || "";
      input.spellcheck = false;
      let timer = 0;
      input.addEventListener("input", () => {
        view.settings[def.key] = input.value;
        editSeq++;
        clearTimeout(timer);
        timer = setTimeout(() => call("set_settings", { settings: view.settings }), 250);
      });
      control.append(input);
      renderControl = (v) => {
        if (document.activeElement !== input) input.value = v.settings[def.key];
      };
      break;
    }
    case "range": {
      const wrap = el("div", "range");
      const r = el("input");
      r.type = "range";
      r.min = String(def.min ?? 0.1);
      r.step = "0.05";
      const out = el("output");
      wrap.append(r, out);
      control.append(wrap);
      const paint = () => {
        const p = ((r.value - r.min) / (r.max - r.min)) * 100;
        r.style.setProperty("--fill", p + "%");
        out.textContent = Number(r.value).toFixed(2);
      };
      r.addEventListener("input", () => {
        paint();
        view.settings[def.key] = Number(r.value);
        editSeq++;
      });
      r.addEventListener("change", () => change(def.key, Number(r.value)));
      renderControl = (v) => {
        r.max = String(def.max ? def.max(v) : v.choices.mouse_sens_max);
        if (document.activeElement !== r) r.value = v.settings[def.key];
        paint();
      };
      break;
    }
  }

  controls.push({
    render(v) {
      const shown = !def.only || def.only(v);
      row.hidden = !shown;
      const on = !def.when || def.when(v.settings);
      row.classList.toggle("off", !on);
      row.title = on ? "" : def.why || "";
      renderControl(v);
    },
  });
  return row;
}

function buildAdvanced() {
  const frag = document.createDocumentFragment();

  // zip.exe
  const row = el("div", "row");
  const text = el("div");
  text.append(el("div", "label", "zip.exe"), el("div", "desc", "La compilación de zip que se usa: junto al launcher, en target\\release o en target\\diag."));
  const control = el("div", "control");
  const pick = el("select", "mono");
  pick.setAttribute("aria-label", "zip.exe");
  pick.addEventListener("change", () => change("zip_exe", pick.value));
  const rescan = el("button", "btn small", "Buscar otra vez");
  rescan.addEventListener("click", () => call("rescan_builds"));
  control.append(pick, rescan);
  row.append(text, control);
  frag.append(row);

  // The run's command.
  const cmdRow = el("div", "row block");
  const cmdText = el("div");
  cmdText.append(el("div", "label", "Línea de comandos"), el("div", "desc", "La partida tal como la inicia el launcher, para PowerShell."));
  const wrap = el("div", "code-wrap");
  const code = el("pre", "code");
  const copy = el("button", "link copy", "Copiar");
  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      copy.textContent = "Copiado";
      setTimeout(() => (copy.textContent = "Copiar"), 1400);
    } catch (_) { /* (no clipboard: nothing to do) */ }
  });
  wrap.append(code, copy);
  cmdRow.append(cmdText, wrap);
  frag.append(cmdRow);

  // zip config.
  const cfgRow = el("div", "row block");
  const cfgHead = el("div", "control");
  cfgHead.style.justifyContent = "space-between";
  const cfgText = el("div");
  cfgText.append(el("div", "label", "Configuración de zip"), el("div", "desc", "Ejecuta zip config y muestra lo que dice: tarjeta, rutas y ajustes."));
  const cfgBtn = el("button", "btn small", "Comprobar");
  cfgBtn.addEventListener("click", async () => {
    cfgBtn.disabled = true;
    cfgBtn.textContent = "Comprobando…";
    await call("check_config");
    cfgBtn.disabled = false;
    cfgBtn.textContent = "Comprobar";
  });
  cfgHead.append(cfgText, cfgBtn);
  const cfgOut = el("pre", "code");
  cfgRow.append(cfgHead, cfgOut);
  frag.append(cfgRow);

  let builtBuilds = "";
  controls.push({
    render(v) {
      const sig = JSON.stringify(v.builds);
      if (sig !== builtBuilds) {
        builtBuilds = sig;
        pick.replaceChildren(...(v.builds.length ? v.builds : [""]).map((b) => {
          const o = el("option", null, b || "no se encuentra zip.exe");
          o.value = b;
          return o;
        }));
      }
      pick.disabled = v.builds.length < 2;
      if (document.activeElement !== pick) pick.value = v.zip_exe || "";
      code.textContent = v.command_line;
      cfgBtn.disabled = cfgBtn.textContent !== "Comprobar" || !v.zip_exe;
      cfgOut.hidden = !v.config_output;
      cfgOut.textContent = v.config_output;
    },
  });
  return frag;
}

// The section in sight, marked in the sidebar.
function spy() {
  const content = $("content");
  const top = content.scrollTop + 80;
  let current = SECTIONS[0].id;
  for (const s of SECTIONS) if ($(s.id).offsetTop <= top) current = s.id;
  if (content.scrollTop + content.clientHeight >= content.scrollHeight - 4) current = SECTIONS[SECTIONS.length - 1].id;
  for (const a of $("nav").children) a.classList.toggle("active", a.dataset.target === current);
}

// ── Rendering the view ───────────────────────────────────────────────

function apply(next) {
  view = next;
  render();
}

function render() {
  const v = view;
  if (!v) return;
  $("version").textContent = v.version;
  for (const c of controls) c.render(v);

  // The game.
  const name = $("game-name");
  name.textContent = v.game_name || "Sin elegir";
  name.classList.toggle("empty", !v.game_name);
  $("game-path").textContent = v.settings.game_exe || "Elige el ejecutable para empezar";
  $("game-path").title = v.settings.game_exe;
  $("pick-game").textContent = v.settings.game_exe ? "Cambiar…" : "Elegir…";

  // The cache.
  const dot = $("cache-dot");
  dot.className = "dot " + ({ ready: "ok", missing: "warn", failed: "bad", checking: "busy" }[v.cache.state] || "");
  $("cache-text").textContent = v.clearing ? "Borrando la caché…" : v.cache.state === "none" ? "Caché" : v.cache.state === "ready" ? v.cache.text : v.cache.state === "checking" ? "Revisando la caché…" : "Faltan shaders en la caché";
  $("cache-line").title = v.cache.text;

  // Whether the card's memory is mapped by the CPU (a resizable BAR).
  const bar = v.bar || { state: "none", text: "", detail: "" };
  $("bar-line").hidden = bar.state === "none";
  $("bar-dot").className = "dot " + (bar.state === "on" ? "ok" : "warn");
  $("bar-text").textContent = bar.text;
  $("bar-line").title = bar.detail;
  $("clear-cache").disabled = v.clearing || !!(v.preload && !finished(v.preload));

  // The action bar.
  const running = v.run && v.run.running;
  const start = $("start");
  start.textContent = running ? "Detener" : "Iniciar";
  start.className = "btn " + (running ? "stop" : "primary");
  start.disabled = !running && v.problems.length > 0;
  $("preload").disabled = !v.can_preload || running;

  // One thing at a time: the run while it goes, else what stops it (or
  // warns), else how the last run ended, else ready.
  const issues = [...v.problems.map((t) => ["bad", t]), ...v.warnings.map((t) => ["warn", t])];
  const showIssues = !running && issues.length > 0;
  $("running").hidden = !(running || (v.run && !showIssues));
  $("issue").hidden = !showIssues;
  $("ready").hidden = running || showIssues || !!v.run;
  if (v.run) {
    $("running").querySelector(".dot").className = "dot " + (running ? "live" : v.run.ended === "sin errores" ? "" : "bad");
    $("running-text").textContent = running
      ? "En marcha · " + clock(v.run.elapsed_ms)
      : "zip terminó · " + v.run.ended;
  }
  if (showIssues) {
    $("issue").className = "issue" + (v.problems.length ? "" : " warn");
    $("issue-text").textContent = issues[0][1];
    $("issue-more").textContent = issues.length > 1 ? "+" + (issues.length - 1) : "ver";
    const pop = $("issues-pop");
    pop.replaceChildren(...issues.map(([kind, t]) => {
      const item = el("div", "item");
      item.append(el("span", "dot " + kind), el("span", null, t));
      return item;
    }));
  } else {
    $("issues-pop").hidden = true;
  }

  // The status line, as a note that goes by itself.
  if (v.status && v.status !== lastStatus) showToast(v.status, v.status_bad);
  lastStatus = v.status;

  renderLoading(v);
  renderOutput(v);
}

function finished(p) {
  return p.phase === "done" || p.phase === "failed" || p.phase === "cancelled";
}

function clock(ms) {
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

function showToast(text, bad) {
  const t = $("toast");
  t.textContent = text;
  t.className = "toast" + (bad ? " bad" : "");
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), bad ? 9000 : 5000);
}

// ── The loading screen ───────────────────────────────────────────────

function renderLoading(v) {
  const p = v.preload;
  $("loading").hidden = !p;
  if (!p) return;
  const done = finished(p);
  const pipes = p.phase === "pipelines" || (done && (p.pipelines_known || p.pipelines > 0));

  $("ld-eyebrow").textContent = done
    ? v.game_name || "Precarga"
    : "Preparando " + (v.game_name || "el juego");
  const stepS = $("ld-step-shaders");
  const stepP = $("ld-step-pipelines");
  stepS.className = p.phase === "shaders" ? "now" : "past";
  stepP.className = p.phase === "pipelines" ? "now" : p.phase === "done" ? "past" : "";

  let count, total, unit;
  if (p.phase === "shaders" || (!pipes && !done)) {
    count = p.shaders;
    total = p.shaders_expected > 0 ? Math.max(p.shaders_expected, p.shaders) : 0;
    unit = "shaders traducidos";
  } else {
    count = p.pipelines;
    total = p.pipelines_known ? p.pipelines_total : 0;
    unit = p.pipelines_known && p.pipelines_total === 0 && !done ? "no hay pipelines que crear" : "pipelines creados";
  }
  if (done) {
    unit = { done: "Caché lista", cancelled: "Precarga cancelada", failed: "La precarga no terminó bien" }[p.phase];
  }

  const countEl = $("ld-count");
  countEl.classList.toggle("check", done && p.phase === "done");
  countEl.textContent = done && p.phase === "done" ? "" : done ? num.format(p.phase === "cancelled" ? count : p.shaders) : num.format(count);
  $("ld-total").textContent = !done && total ? "/ " + num.format(total) : "";
  $("ld-unit").textContent = unit;

  const bar = $("ld-bar");
  const known = total > 0 && !done;
  bar.className = "bar" + (done ? (p.phase === "done" ? " done" : p.phase === "failed" ? " failed" : "") : known ? "" : " indeterminate");
  $("ld-fill").style.setProperty("--progress", done ? 1 : known ? Math.min(1, count / total) : 0);

  $("ld-elapsed").textContent = done ? "" : clock(p.elapsed_ms);
  const rate = p.step_elapsed_ms > 1500 ? count / (p.step_elapsed_ms / 1000) : 0;
  $("ld-rate").textContent = !done && rate > 0 ? num.format(Math.round(rate)) + " / s" : "";
  $("ld-eta").textContent = !done && known && rate > 0 && total > count ? "quedan ≈ " + clock(((total - count) / rate) * 1000) : "";

  const summary = $("ld-summary");
  summary.hidden = !done || p.phase === "cancelled";
  if (done) {
    const parts = [num.format(p.shaders) + " shaders"];
    if (p.pipelines_known || p.pipelines) parts.push(num.format(p.pipelines) + " pipelines");
    if (p.shader_failures) parts.push(num.format(p.shader_failures) + " shaders sin traducir");
    if (p.pipeline_failures) parts.push(num.format(p.pipeline_failures) + " pipelines fallidos");
    parts.push(clock(p.elapsed_ms));
    summary.textContent = parts.join("  ·  ");
  }
  const msg = $("ld-message");
  msg.hidden = p.phase !== "failed";
  msg.textContent = p.message;

  $("ld-cancel").hidden = done;
  $("ld-close").hidden = !done;
  const ldStart = $("ld-start");
  ldStart.hidden = p.phase !== "done";
  ldStart.disabled = v.problems.length > 0;
  ldStart.textContent = v.problems.length && v.cache.state === "checking" ? "Revisando caché…" : "Iniciar";
  ldStart.title = v.problems[0] || "";

  if (p.phase === "failed" && !detailsOpen && !renderLoading.openedOnFail) {
    renderLoading.openedOnFail = true;
    detailsOpen = true;
  }
  $("ld-details-toggle").textContent = detailsOpen ? "Ocultar detalles" : "Ver detalles";
  const log = $("ld-log");
  log.hidden = !detailsOpen;
  if (detailsOpen) fillLog(log, p.lines.join("\n"));
}

function fillLog(pre, text) {
  if (pre.textContent === text) return;
  const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 8;
  pre.textContent = text;
  if (atEnd) pre.scrollTop = pre.scrollHeight;
}

function renderOutput(v) {
  const d = $("output");
  d.hidden = !outputOpen || !v.run;
  $("show-output").textContent = outputOpen ? "Ocultar salida" : "Salida";
  if (d.hidden) return;
  $("output-state").textContent = v.run.running ? clock(v.run.elapsed_ms) : "terminó · " + v.run.ended;
  fillLog($("output-log"), v.run.console || "zip todavía no ha escrito nada.");
}

// ── Wiring ───────────────────────────────────────────────────────────

function wire() {
  if (tauri) {
    const win = tauri.window.getCurrentWindow();
    $("win-min").addEventListener("click", () => win.minimize());
    $("win-max").addEventListener("click", () => win.toggleMaximize());
    $("win-close").addEventListener("click", () => win.close());
  }

  $("pick-game").addEventListener("click", () => call("pick_game"));
  $("start").addEventListener("click", () => call(view.run && view.run.running ? "stop" : "start"));
  $("preload").addEventListener("click", () => {
    detailsOpen = false;
    renderLoading.openedOnFail = false;
    call("preload");
  });

  for (const b of document.querySelectorAll("[data-folder]")) {
    b.addEventListener("click", () => call("open_folder", { name: b.dataset.folder }));
  }

  $("issue").addEventListener("click", (e) => {
    e.stopPropagation();
    $("issues-pop").hidden = !$("issues-pop").hidden;
  });
  document.addEventListener("click", (e) => {
    if (!$("issues-pop").contains(e.target)) $("issues-pop").hidden = true;
  });
  $("toast").addEventListener("click", () => ($("toast").hidden = true));

  $("show-output").addEventListener("click", () => {
    outputOpen = !outputOpen;
    render();
  });
  $("output-close").addEventListener("click", () => {
    outputOpen = false;
    render();
  });

  // The loading screen.
  $("ld-cancel").addEventListener("click", () => call("cancel_preload"));
  $("ld-close").addEventListener("click", () => call("dismiss_preload"));
  $("ld-start").addEventListener("click", async () => {
    await call("dismiss_preload");
    call("start");
  });
  $("ld-details-toggle").addEventListener("click", () => {
    detailsOpen = !detailsOpen;
    render();
  });

  // Clearing the cache, confirmed.
  $("clear-cache").addEventListener("click", async () => {
    let size;
    try {
      size = await invoke("cache_size");
    } catch (e) {
      showToast(String(e), true);
      return;
    }
    if (!size.files) {
      showToast("La caché ya está vacía.");
      return;
    }
    $("confirm-size").textContent = `Se borrarán ${sizeText(size.bytes)} en ${num.format(size.files)} archivos: shaders traducidos, pipelines e imagen preparada del juego.`;
    $("confirm").hidden = false;
    $("confirm-cancel").focus();
  });
  $("confirm-cancel").addEventListener("click", () => ($("confirm").hidden = true));
  $("confirm-ok").addEventListener("click", () => {
    $("confirm").hidden = true;
    call("clear_cache");
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      $("confirm").hidden = true;
      $("issues-pop").hidden = true;
    }
  });

  // (No browser menu or reload in a desktop window.)
  document.addEventListener("contextmenu", (e) => {
    if (!e.target.closest("input, pre, .code")) e.preventDefault();
  });
}

function sizeText(bytes) {
  const mib = bytes / (1024 * 1024);
  return mib >= 1024 ? (mib / 1024).toFixed(1).replace(".", ",") + " GB" : Math.round(mib) + " MB";
}

// Polled: faster while something moves on screen.
async function poll() {
  await call("state");
  const busy = view && ((view.preload && !finished(view.preload)) || (view.run && view.run.running) || view.cache.state === "checking" || view.clearing);
  setTimeout(poll, busy ? 400 : 1500);
}

build();
wire();
poll();
