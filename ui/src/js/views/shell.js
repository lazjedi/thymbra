// @ts-check
// The app frame for an open workspace (docs/spec/ui.md, Window): the top bar,
// the bars under it, the sidebar and the detail, and the data they show. It
// reads procedures and runs from the daemon, and again when the live view
// says they changed (docs/spec/ui.md, Data).

import { $, brand, h, icon, inlineCode, mount, snack } from "../dom.js";
import { formatTime, t } from "../i18n.js";
import { Daemon, HttpError } from "../http.js";
import { Link, messageOf } from "../connection.js";
import { LiveLog } from "../output.js";
import { Refresher, isOpen, summaryOf, upsert } from "../runs.js";
import { readEvents } from "../sse.js";
import { applyTheme, nextTheme, themeIcon } from "../theme.js";
import * as rust from "../tauri.js";
import { RunView } from "./run.js";
import { paintSidebar } from "./sidebar.js";

/** No bytes at all, keep-alive comments included, for this long: the stream is dead. */
const SILENCE_MS = 45_000;

/**
 * @typedef {object} ShellActions
 * @property {() => void} pick "Open folder…"
 * @property {(dir: string) => void} open a recent workspace
 */

export class Shell {
  /**
   * @param {object} o
   * @param {string} o.appVersion
   * @param {Theme} o.theme
   * @param {string | null} o.note a note for the bar, such as an invalid `ui.toml`
   * @param {ShellActions} o.act
   */
  constructor({ appVersion, theme, note, act }) {
    this.appVersion = appVersion;
    this.theme = theme;
    /** @type {string[]} */
    this.notes = note ? [note] : [];
    this.act = act;
    /** @type {Link | null} */
    this.link = null;
    /** @type {import("../connection.js").LinkView} */
    this.view = { state: "connecting" };
    /** @type {Daemon | null} */
    this.daemon = null;
    /** @type {ProcedureInfo[] | null} `null` until the first answer */
    this.procedures = null;
    /** @type {RunSummary[] | null} `null` until the first answer */
    this.runs = null;
    /** @type {import("./sidebar.js").Selection | null} */
    this.selected = null;
    /** @type {RunView | null} the selected run's view */
    this.runView = null;
    /** @type {string | null} a step to open when the selected run arrives */
    this.focusStep = null;
    /** @type {Refresher<RunInfo> | null} reads a run again after its events */
    this.refresher = null;
    /** @type {Map<string, LiveLog>} outputs of the selected run, by `<step>/<attempt>` */
    this.logs = new Map();
    /** @type {Map<string, import("./run.js").Progress>} the selected run's last progress, by step */
    this.progress = new Map();
    /** @type {Map<string, boolean>} steps the user opened or closed, by `<run>/<step>` */
    this.toggles = new Map();
    /** @type {WorkspaceInfo | null} */
    this.ws = null;
    /** @type {WorkspaceInfo[]} */
    this.recent = [];

    // Coming back from the editor: `GET /procedures` reads the files as they are now.
    window.addEventListener("focus", () => this.loadProcedures());
    document.addEventListener("keydown", (e) => {
      if (e.key !== "Escape") return;
      if (closeMenu()) return;
      if ($("#app").classList.contains("drawer")) {
        this.drawer(false);
        $(".menu-btn").focus();
      }
    });
    $("#scrim").addEventListener("click", () => this.drawer(false));
    // Running times move on their own.
    setInterval(() => {
      const run = this.runView?.run;
      if (run && isOpen(run)) this.runView?.tick();
    }, 1000);
  }

  /**
   * Shows the workspace in `opened` and connects to its daemon.
   * @param {Opened} opened
   */
  show(opened) {
    this.hide();
    this.ws = opened.workspace;
    this.recent = opened.recent;
    this.procedures = null;
    this.runs = null;
    this.selected = null;
    this.runView = null;
    this.focusStep = null;
    this.refresher = null;
    this.logs.clear();
    this.progress.clear();
    this.daemon = null;
    $("#screen").hidden = true;
    const app = $("#app");
    app.hidden = false;
    mount(app);
    this.paintTop();
    this.paintBars();
    this.paintSidebar();
    this.paintDetail();
    const link = new Link({
      connection: rust.connection,
      startDaemon: rust.startDaemon,
      status: (conn) => new Daemon(conn).status(),
      live: (conn, signal) => this.live(conn, signal),
      onChange: (view) => {
        if (this.link !== link) return;
        this.view = view;
        if (view.state === "connected") {
          const daemon = new Daemon(view.conn);
          this.daemon = daemon;
          this.refresher = new Refresher(
            (id) => daemon.run(id),
            (_, run) => this.gotRun(daemon, run),
            (id, e) => this.runFailed(daemon, id, e),
          );
          this.loadAll();
        }
        this.paintDaemon();
        this.paintBars();
      },
    });
    this.link = link;
    link.run();
  }

  /** Stops following the daemon, before another workspace or a screen. */
  hide() {
    this.link?.stop();
    this.link = null;
  }

  /**
   * Follows `GET /events` until it ends, fails or stays silent too long.
   * @param {Connection} conn
   * @param {AbortSignal} signal
   */
  async live(conn, signal) {
    const ctrl = new AbortController();
    const stop = () => ctrl.abort();
    signal.addEventListener("abort", stop, { once: true });
    let heard = Date.now();
    let silent = false;
    const watch = setInterval(() => {
      if (Date.now() - heard > SILENCE_MS) {
        silent = true;
        ctrl.abort();
      }
    }, 5000);
    try {
      const body = await new Daemon(conn).events(ctrl.signal);
      await readEvents(body, (m) => this.onEvent(m), () => (heard = Date.now()));
    } catch (e) {
      throw silent ? new Error(t("bar.silent")) : e;
    } finally {
      clearInterval(watch);
      signal.removeEventListener("abort", stop);
    }
  }

  /**
   * One event of the live view. They say what changed; the answers to
   * reading it again say how.
   * @param {import("../sse.js").SseMessage} m
   */
  onEvent(m) {
    /** @type {any} */
    let d;
    try {
      d = JSON.parse(m.data);
    } catch {
      return; // not JSON: the daemon's bug; the next read fixes the view
    }
    switch (m.event) {
      case "procedures":
        this.loadProcedures();
        break;
      case "appended":
        this.refresher?.changed(d.run_id);
        // A run that starts moves its procedure's next run.
        if (d.event?.type === "run_started") this.loadProcedures();
        break;
      case "output":
        this.onOutput(d);
        break;
      case "progress":
        this.onProgress(d);
        break;
      case "lagged":
        this.loadAll();
        break;
    }
  }

  /** Reads everything again: after connecting, and after missed events. */
  loadAll() {
    this.loadProcedures();
    this.loadRuns();
    if (this.selected?.kind === "run") {
      this.logs.clear();
      this.refresher?.changed(this.selected.id);
    }
  }

  async loadRuns() {
    const daemon = this.daemon;
    if (!daemon || this.view.state !== "connected") return;
    try {
      const runs = await daemon.runs();
      if (daemon !== this.daemon) return;
      this.runs = runs;
      this.paintSidebar();
    } catch {
      // As in `loadProcedures`.
    }
  }

  /**
   * A run read again after its events.
   * @param {Daemon} daemon
   * @param {RunInfo} run
   */
  gotRun(daemon, run) {
    if (daemon !== this.daemon) return;
    this.runs = upsert(this.runs ?? [], summaryOf(run));
    this.paintSidebar();
    if (this.selected?.kind !== "run" || this.selected.id !== run.run_id || !this.runView) return;
    if (this.runView.run?.run_id === run.run_id) {
      this.runView.update(run);
    } else {
      mount($("#detail"));
      this.runView.show(run, this.focusStep);
      this.focusStep = null;
    }
  }

  /**
   * @param {Daemon} daemon
   * @param {string} id
   * @param {unknown} e
   */
  runFailed(daemon, id, e) {
    if (daemon !== this.daemon) return;
    // The link notices a daemon that is gone; a run that is gone is worth saying.
    if (e instanceof HttpError && e.status === 404 && this.selected?.kind === "run" && this.selected.id === id) {
      snack(messageOf(e));
    }
  }

  /**
   * Shows run `id`, at `step` if given.
   * @param {string} id
   * @param {string | null} step
   */
  openRun(id, step) {
    this.drawer(false);
    if (this.selected?.kind === "run" && this.selected.id === id && this.runView?.run) {
      if (step) this.runView.focus(step);
      return;
    }
    this.selected = { kind: "run", id };
    this.focusStep = step;
    this.logs.clear();
    this.progress.clear();
    this.runView = new RunView($("#detail"), this.runHost(id));
    $("#detail").replaceChildren(h("div", { class: "placeholder" }, icon("history"), h("p", {}, t("run.loading"))));
    this.paintSidebar();
    this.refresher?.changed(id);
  }

  /** @param {string} path */
  openProcedure(path) {
    this.drawer(false);
    this.selected = { kind: "procedure", path };
    this.runView = null;
    this.paintSidebar();
    this.paintDetail();
  }

  /**
   * What the run view of run `id` asks for.
   * @param {string} id
   * @returns {import("./run.js").RunViewHost}
   */
  runHost(id) {
    const procedurePath = () => {
      const run = this.runView?.run;
      return run ? this.procedures?.find((p) => p.id === run.procedure_id)?.path : undefined;
    };
    return {
      // Plugin steps write an output file; `notify` writes none.
      log: (s) =>
        s.executor.startsWith("plugin:") && s.executor !== "plugin:notify" && s.attempt > 0
          ? this.logFor(id, s.id, s.attempt)
          : null,
      progress: (step) => this.progress.get(step),
      toggled: (step) => this.toggles.get(`${id}/${step}`),
      toggle: (step, open) => this.toggles.set(`${id}/${step}`, open),
      openEditor: () => {
        const path = procedurePath();
        if (path) rust.openPath(path).catch((e) => snack(messageOf(e)));
        else snack(t("run.no_procedure_file"));
      },
    };
  }

  /**
   * The output of an attempt of the selected run's step: made on first use,
   * from its output file, then live.
   * @param {string} run
   * @param {string} step
   * @param {number} attempt
   */
  logFor(run, step, attempt) {
    const key = `${step}/${attempt}`;
    const known = this.logs.get(key);
    if (known) return known;
    const log = new LiveLog();
    this.logs.set(key, log);
    log.reading();
    const daemon = this.daemon;
    daemon
      ?.output(run, step, attempt)
      .catch(() => "") // no file yet, or the daemon is gone: the live lines still come
      .then((text) => {
        if (this.logs.get(key) !== log) return;
        log.filled(text);
        this.runView?.paintLive(step);
      });
    return log;
  }

  /** @param {{run_id: string, step: string, attempt: number, line: string}} d */
  onOutput(d) {
    if (this.selected?.kind !== "run" || this.selected.id !== d.run_id) return;
    if (this.logFor(d.run_id, d.step, d.attempt).add(d.line)) this.runView?.paintLive(d.step);
  }

  /** @param {{run_id: string, step: string | null, ratio: number | null, message: string | null}} d */
  onProgress(d) {
    if (this.selected?.kind !== "run" || this.selected.id !== d.run_id || !d.step) return;
    this.progress.set(d.step, { ratio: d.ratio, message: d.message });
    this.runView?.paintLive(d.step);
  }

  async loadProcedures() {
    const daemon = this.daemon;
    if (!daemon || this.view.state !== "connected") return;
    try {
      const list = await daemon.procedures();
      if (daemon !== this.daemon) return;
      this.procedures = list;
      this.paintSidebar();
      if (this.selected?.kind !== "run") this.paintDetail();
    } catch {
      // The link notices a daemon that is gone; nothing to add here.
    }
  }

  // ---------- Top bar ----------

  paintTop() {
    const ws = /** @type {WorkspaceInfo} */ (this.ws);
    const parent = ws.root.slice(0, ws.root.length - ws.name.length).replace(/[\\/]$/, "");
    const chip = h(
      "button",
      {
        class: "ws",
        title: t("top.workspace", { path: ws.root }),
        "aria-haspopup": "menu",
        onclick: () => this.menu(chip),
      },
      icon("folder"),
      h("span", { class: "name" }, ws.name),
      h("span", { class: "path" }, parent),
      icon("expand_more"),
    );
    const theme = h("button", { class: "icon-btn", id: "theme", onclick: () => this.toggleTheme() });
    $("#topbar").replaceChildren(
      h(
        "button",
        {
          class: "icon-btn menu-btn",
          "aria-label": t("top.open_sidebar"),
          "aria-controls": "sidebar",
          "aria-expanded": "false",
          onclick: () => this.drawer(!$("#app").classList.contains("drawer")),
        },
        icon("menu"),
      ),
      brand(),
      chip,
      h("span", { class: "spacer" }),
      h("span", { class: "daemon", id: "daemon" }),
      theme,
    );
    this.paintTheme();
    this.paintDaemon();
  }

  paintDaemon() {
    const v = this.view;
    const [dot, label] =
      v.state === "connected"
        ? ["", t("daemon.running")]
        : v.state === "retrying"
          ? ["off", t("daemon.not_connected")]
          : v.state === "starting"
            ? ["wait", t("daemon.starting")]
            : ["wait", t("daemon.connecting")];
    const el = $("#daemon");
    el.title = v.state === "connected" ? t("daemon.title", { version: v.conn.version, http: v.conn.http }) : label;
    el.replaceChildren(h("span", { class: `dot ${dot}`.trim() }), h("span", { class: "label" }, label));
  }

  paintTheme() {
    const b = $("#theme");
    const name = t(`theme.${this.theme}`);
    b.replaceChildren(icon(themeIcon(this.theme)));
    b.setAttribute("aria-label", t("theme.change", { theme: name }));
    b.title = t("theme.current", { theme: name });
  }

  async toggleTheme() {
    this.theme = nextTheme(this.theme);
    applyTheme(this.theme);
    this.paintTheme();
    try {
      await rust.setTheme(this.theme);
    } catch (e) {
      snack(messageOf(e));
    }
  }

  /**
   * The workspace menu: recent workspaces and "Open folder…".
   * @param {HTMLElement} anchor
   */
  menu(anchor) {
    if (closeMenu()) return;
    const others = this.recent.filter((w) => w.root !== this.ws?.root);
    /** @param {HTMLElement} el */
    const item = (el) => h("li", { role: "none" }, el);
    const list = h(
      "ul",
      { class: "menu", id: "menu", role: "menu" },
      others.length ? h("li", { class: "menu-h", role: "presentation" }, t("menu.recent")) : null,
      others.map((w) =>
        item(
          h(
            "button",
            { class: "menu-item", role: "menuitem", disabled: !w.exists, onclick: () => (closeMenu(), this.act.open(w.root)) },
            icon(w.exists ? "folder" : "folder_off"),
            h("span", { class: "txt" }, h("span", { class: "l1" }, w.name), h("span", { class: "l2" }, w.root)),
          ),
        ),
      ),
      others.length ? h("li", { class: "menu-sep", role: "separator" }) : null,
      item(
        h(
          "button",
          { class: "menu-item", role: "menuitem", onclick: () => (closeMenu(), this.act.pick()) },
          icon("folder_open"),
          h("span", { class: "txt" }, t("action.open_folder")),
        ),
      ),
    );
    const r = anchor.getBoundingClientRect();
    list.style.top = `${r.bottom + 4}px`;
    list.style.left = `${Math.max(8, Math.min(r.left, window.innerWidth - 268))}px`;
    document.body.append(list);
    anchor.setAttribute("aria-expanded", "true");
    const first = list.querySelector("button:not(:disabled)");
    if (first instanceof HTMLElement) first.focus();
    setTimeout(() => document.addEventListener("click", outside, true));
    /** @param {MouseEvent} e */
    function outside(e) {
      const target = e.target instanceof Node ? e.target : null;
      // An item closes the menu itself.
      if (target && list.isConnected && list.contains(target)) return;
      document.removeEventListener("click", outside, true);
      // A click on the chip closes it through the chip's own handler.
      if (target && anchor.contains(target)) return;
      closeMenu();
    }
  }

  /** @param {boolean} open */
  drawer(open) {
    $("#app").classList.toggle("drawer", open);
    $(".menu-btn").setAttribute("aria-expanded", String(open));
    if (open) $("#sidebar").querySelector("button")?.focus();
  }

  // ---------- Bars under the top bar ----------

  paintBars() {
    const v = this.view;
    /** @type {HTMLElement[]} */
    const bars = [];
    if (v.state === "starting") {
      bars.push(bar("wait", "hourglass_top", t("bar.starting")));
    } else if (v.state === "retrying") {
      const text = t(v.lost ? "bar.reconnecting" : "bar.cannot_connect", {
        message: v.message,
        seconds: Math.round(v.retryIn / 1000),
      });
      bars.push(
        bar(
          "error",
          "sync_problem",
          text,
          h("button", { class: "btn text", onclick: () => this.link?.retryNow() }, t("action.retry_now")),
          h("button", { class: "btn text", onclick: () => this.link?.startDaemon() }, t("action.start_daemon")),
        ),
      );
    } else if (v.state === "connected" && v.conn.version !== this.appVersion) {
      bars.push(bar("", "info", t("bar.version", { daemon: v.conn.version, app: this.appVersion })));
    }
    this.notes.forEach((note, i) =>
      bars.push(
        bar(
          "",
          "warning",
          note,
          h(
            "button",
            {
              class: "btn text",
              onclick: () => {
                this.notes.splice(i, 1);
                this.paintBars();
              },
            },
            t("action.dismiss"),
          ),
        ),
      ),
    );
    $("#bars").replaceChildren(...bars);
  }

  // ---------- Sidebar ----------

  paintSidebar() {
    paintSidebar($("#sidebar"), {
      procedures: this.procedures,
      runs: this.runs,
      selected: this.selected,
      openProcedure: (path) => this.openProcedure(path),
      openRun: (id, step) => this.openRun(id, step),
    });
  }

  // ---------- Detail ----------

  /** The detail of a procedure, or the placeholder; a run draws its own. */
  paintDetail() {
    const detail = $("#detail");
    const sel = this.selected;
    const p = sel?.kind === "procedure" ? this.procedures?.find((x) => x.path === sel.path) : undefined;
    if (!p) {
      detail.replaceChildren(
        h("div", { class: "placeholder" }, icon("description"), h("p", {}, t("detail.choose"))),
      );
      return;
    }
    // An invalid file's schedule is not known, so no chip claims one.
    const chips = [
      p.state === "invalid" ? null : h("span", { class: "chip" }, icon("schedule"), p.schedule ?? t("detail.manual")),
      p.next_run ? h("span", { class: "chip" }, icon("event"), t("detail.next", { when: formatTime(p.next_run) })) : null,
    ];
    const errors = p.diagnostics.length
      ? [
          h(
            "div",
            { class: "banner", role: "alert" },
            icon("error", "fill"),
            h(
              "div",
              {},
              h("b", {}, t(p.state === "invalid" ? "detail.invalid" : "detail.warnings")),
              p.state === "invalid" ? h("p", {}, t("detail.paused")) : null,
            ),
          ),
          h("ul", { class: "errs" }, p.diagnostics.map(diagnostic)),
        ]
      : [];
    const inner = h(
      "div",
      { class: "detail-inner" },
      h("div", { class: "crumb" }, icon("description"), h("span", { class: "mono" }, p.path)),
      h("h1", {}, p.title ?? p.id ?? p.path),
      h("div", { class: "chips" }, chips),
      h(
        "div",
        { class: "actions" },
        h(
          "button",
          {
            class: "btn tonal",
            onclick: () => rust.openPath(p.path).catch((e) => snack(messageOf(e))),
          },
          icon("open_in_new"),
          t("action.open_in_editor"),
        ),
      ),
      errors,
    );
    detail.replaceChildren(inner);
  }
}

/**
 * One error or warning: its line, then what is wrong and how to fix it.
 * @param {DiagnosticInfo} d
 */
function diagnostic(d) {
  return h(
    "li",
    { class: d.severity },
    h("span", { class: "loc" }, d.line === null ? "" : t("detail.line", { line: d.line })),
    h("span", {}, d.field ? h("span", { class: "mono" }, `${d.field}: `) : null, inlineCode(d.message)),
    d.hint ? h("span", { class: "hint muted" }, inlineCode(d.hint)) : null,
  );
}

/**
 * @param {string} kind `wait`, `error` or ``
 * @param {string} sym
 * @param {string} text
 * @param {...HTMLElement} buttons
 */
function bar(kind, sym, text, ...buttons) {
  return h("div", { class: `bar ${kind}`.trim(), role: kind === "error" ? "alert" : "status" }, icon(sym), h("span", { class: "txt" }, text), buttons);
}

/** Closes the workspace menu; says whether one was open. */
function closeMenu() {
  const menu = document.getElementById("menu");
  if (!menu) return false;
  menu.remove();
  document.querySelector(".ws")?.setAttribute("aria-expanded", "false");
  return true;
}
