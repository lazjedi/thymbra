// @ts-check
// The app frame for an open workspace (docs/spec/ui.md, Window): the top bar,
// the bars under it, the sidebar and the detail, and the data they show. It
// reads procedures and runs from the daemon, and again when the live view
// says they changed (docs/spec/ui.md, Data).

import { $, brand, h, icon, inlineCode, mount, snack } from "../dom.js";
import { t } from "../i18n.js";
import { Daemon, HttpError } from "../http.js";
import { Link, messageOf } from "../connection.js";
import { takenIds } from "../ids.js";
import { LiveLog } from "../output.js";
import { Refresher, isOpen, summaryOf, upsert } from "../runs.js";
import { readEvents } from "../sse.js";
import { applyTheme, nextTheme, themeIcon } from "../theme.js";
import * as rust from "../tauri.js";
import { parseTrayKey } from "../tray.js";
import { setNames, unsetOf } from "../secrets.js";
import { withEvent } from "../notifications.js";
import { scheduled } from "../daemon.js";
import { approvalOf, openRunsOf, revokeAsks } from "../approvals.js";
import {
  forgetPlanDialog,
  installDialog,
  clearLogDialog,
  loginOffDialog,
  newProcedureDialog,
  removeDialog,
  removeSecretDialog,
  restartDialog,
  revokeDialog,
  runDialog,
  secretDialog,
  trustDialog,
  untrustDialog,
} from "./dialogs.js";
import { paintPlugins, revealPlugin } from "./plugins.js";
import { paintSecrets } from "./secrets.js";
import { paintNotifications } from "./notifications.js";
import { paintAbout } from "./about.js";
import { paintDaemonPage } from "./daemon.js";
import { LogView } from "./daemonlog.js";
import { LogState, MORE_LINES, POLL_MS } from "../daemonlog.js";
import { paintApprovals } from "./approvals.js";
import { closeMenu, popup } from "./menu.js";
import { paintHistory } from "./history.js";
import { PAGE, fits, queryOf, startFilter } from "../history.js";
import { OPEN_STATUSES, RunList, windowOf } from "../runlist.js";
import { RUNS_SHOWN, paintProcedure } from "./procedure.js";
import { RunView } from "./run.js";
import { paintSidebar, watchFog } from "./sidebar.js";

/** The newest runs the sidebar and the tray follow, besides every open one. */
const RECENT = 50;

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
   * @param {boolean} o.closeToTray "Keep running in the tray"
   * @param {boolean} o.tray the desktop has a tray
   * @param {import("../tray.js").TrayFeed} o.feed what the tray shows
   * @param {string | null} o.note a note for the bar, such as an invalid `ui.toml`
   * @param {ShellActions} o.act
   */
  constructor({ appVersion, theme, closeToTray, tray, feed, note, act }) {
    this.appVersion = appVersion;
    this.theme = theme;
    this.closeToTray = closeToTray;
    this.tray = tray;
    this.feed = feed;
    /** @type {string | null} a procedure just made, to open when the list has it */
    this.created = null;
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
    /** @type {RunSummary[] | null} the newest runs and every open one, for the sidebar and the tray; `null` until the first answer */
    this.runs = null;
    /** the selected procedure's newest runs */
    this.procRuns = this.newRunList("procedure");
    /** the Runs page's runs, as its filters keep them */
    this.history = this.newRunList("history");
    /** @type {import("./sidebar.js").Selection | null} */
    this.selected = null;
    /** @type {RunView | null} the selected run's view */
    this.runView = null;
    /** @type {string | null} a step to open when the selected run arrives */
    this.focusStep = null;
    /** @type {Refresher<RunInfo> | null} reads a run again after its events */
    this.refresher = null;
    /** @type {Refresher<ProcedureDetail> | null} reads the selected procedure's file again */
    this.detailRefresher = null;
    /** @type {ProcedureDetail | null} the selected procedure, as `GET /procedures/{id}` gave it */
    this.detail = null;
    /** "Run now" is on its way. */
    this.starting = false;
    /** The procedure's "Approve" is on its way. */
    this.approving = false;
    /** @type {Map<string, LiveLog>} outputs of the selected run, by `<step>/<attempt>` */
    this.logs = new Map();
    /** @type {Map<string, import("./run.js").Progress>} the selected run's last progress, by step */
    this.progress = new Map();
    /** @type {Map<string, boolean>} steps the user opened or closed, by `<run>/<step>` */
    this.toggles = new Map();
    /** @type {PluginList | null} the plugins page's data, `null` until the daemon answers */
    this.plugins = null;
    /** @type {string | null} why `GET /plugins` failed */
    this.pluginsError = null;
    /** @type {Map<string, boolean>} plugin cards the user opened or closed, by id */
    this.pluginToggles = new Map();
    /** @type {string | null} a plugin card to scroll to when the page has it */
    this.reveal = null;
    /** @type {string | null} the operating system for the About page, asked for when it first opens */
    this.system = null;
    /** @type {SecretList | null} the user's secrets by name, `null` until the daemon answers */
    this.secretList = null;
    /** @type {string | null} why `GET /secrets` failed */
    this.secretsError = null;
    /** @type {NotificationSettings | null} `null` until the daemon answers */
    this.notifications = null;
    /** @type {string | null} why `GET /notifications` failed */
    this.notificationsError = null;
    /** a change of the settings is running */
    this.notifyBusy = false;
    /** a test message on its way, per channel */
    this.testing = { os: false, webhook: false };
    /** @type {{ os: import("./notifications.js").TestResult | null, webhook: import("./notifications.js").TestResult | null }} the last tests' results */
    this.tested = { os: null, webhook: null };
    /** @type {DaemonReport | null} the Daemon page's data, `null` until the CLI answers */
    this.daemonReport = null;
    /** @type {string | null} why `daemon status --json` failed */
    this.daemonReportError = null;
    /** "Start at login" is being changed */
    this.loginBusy = false;
    /** @type {ReturnType<typeof setInterval> | null} reads the daemon log every 2 s while the Daemon page shows */
    this.logTimer = null;
    /** @type {LogState} the lines of the daemon log the page has */
    this.daemonLog = new LogState();
    /** @type {string | null} why `daemon log --json` failed */
    this.daemonLogError = null;
    /** a read of the log is on its way */
    this.logReading = false;
    /** @type {"full" | "after" | null} a read asked for while one was on its way */
    this.logPending = null;
    this.logView = this.newLogView();
    /** @type {ApprovalList | null} this workspace's approvals and stored plans, `null` until the CLI answers */
    this.approvalList = null;
    /** @type {string | null} why `approvals --json` failed */
    this.approvalsError = null;
    /** @type {import("../history.js").HistoryFilter} the Runs page's filters, kept while the workspace is open */
    this.historyFilter = startFilter();
    /** where the Runs page was scrolled to when a run opened from it */
    this.historyScroll = 0;
    /** the run on screen was opened from the Runs page: it has "← Runs" */
    this.fromHistory = false;
    /** @type {WorkspaceInfo | null} */
    this.ws = null;
    /** @type {WorkspaceInfo[]} */
    this.recent = [];

    // Coming back from the editor: `GET /procedures` reads the files as they
    // are now; a terminal may have changed the plugins.
    window.addEventListener("focus", () => {
      this.loadProcedures();
      this.loadSecrets();
      if (this.selected?.kind === "plugins") this.loadPlugins();
      // A terminal may have changed the settings.
      if (this.selected?.kind === "notifications") this.loadNotifications();
      // A terminal may have run `thymbra daemon install` or `stop`.
      if (this.selected?.kind === "daemon") {
        this.loadDaemonPage();
        this.readLog(false);
      }
      // ... or `thymbra approvals revoke`.
      this.loadApprovals();
    });
    document.addEventListener("keydown", (e) => {
      if (e.key !== "Escape") return;
      if (closeMenu()) return;
      if ($("#app").classList.contains("drawer")) {
        this.drawer(false);
        $(".menu-btn").focus();
      }
    });
    $("#scrim").addEventListener("click", () => this.drawer(false));
    watchFog($("#sidebar"));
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
    this.detailRefresher = null;
    this.detail = null;
    this.created = null;
    this.plugins = null;
    this.pluginsError = null;
    this.pluginToggles.clear();
    this.reveal = null;
    this.secretList = null;
    this.secretsError = null;
    this.resetNotifications();
    this.daemonReport = null;
    this.daemonReportError = null;
    this.loginBusy = false;
    this.stopLog();
    this.daemonLog = new LogState();
    this.daemonLogError = null;
    this.logReading = false;
    this.logPending = null;
    this.logView = this.newLogView();
    this.approvalList = null;
    this.approvalsError = null;
    this.historyFilter = startFilter();
    this.procRuns = this.newRunList("procedure");
    this.history = this.newRunList("history");
    this.historyScroll = 0;
    this.fromHistory = false;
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
          this.detailRefresher = new Refresher(
            (id) => daemon.procedure(id),
            (_, detail) => this.gotDetail(daemon, detail),
          );
          this.loadAll();
        } else if (view.state === "retrying" && this.selected?.kind === "daemon") {
          this.loadDaemonPage();
        }
        if (this.selected?.kind === "about") this.paintDetail();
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
    this.feed.update(null);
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
        // Who uses a plugin or a secret comes from the procedures.
        if (this.selected?.kind === "plugins") this.loadPlugins();
        this.loadSecrets();
        // An approval given or taken back.
        this.loadApprovals();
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
      case "runs":
        // Runs deleted by `runs.retention_days`, or the index rebuilt.
        this.loadRuns();
        this.procRuns.reload();
        this.history.reload();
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
    this.procRuns.reload();
    this.history.reload();
    if (this.selected?.kind === "plugins") this.loadPlugins();
    this.loadSecrets();
    if (this.selected?.kind === "notifications") this.loadNotifications();
    if (this.selected?.kind === "daemon") this.loadDaemonPage();
    this.loadApprovals();
    if (this.selected?.kind === "run") {
      this.logs.clear();
      this.refresher?.changed(this.selected.id);
    }
  }

  async loadRuns() {
    const daemon = this.daemon;
    if (!daemon || this.view.state !== "connected") return;
    try {
      const [recent, open] = await Promise.all([
        daemon.runs({ limit: RECENT }),
        daemon.runs({ statuses: OPEN_STATUSES, limit: 0 }),
      ]);
      if (daemon !== this.daemon) return;
      this.runs = windowOf(recent.runs, open.runs);
      this.paintSidebar();
      if (this.selected?.kind === "procedure" || this.selected?.kind === "history") this.paintDetail();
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
    const summary = summaryOf(run);
    this.runs = upsert(this.runs ?? [], summary);
    this.procRuns.update(summary, (r) => r.procedure_id === this.procRuns.query?.procedure);
    this.history.update(summary, (r) => fits(r, this.historyFilter, Date.now()));
    this.paintSidebar();
    if (this.selected?.kind === "procedure" || this.selected?.kind === "history") this.paintDetail();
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
    this.fromHistory = this.selected?.kind === "history";
    if (this.fromHistory) this.historyScroll = $("#detail").scrollTop;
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
    if (!(this.selected?.kind === "procedure" && this.selected.path === path)) this.detail = null;
    this.selected = { kind: "procedure", path };
    this.runView = null;
    this.followProcedureRuns();
    this.paintSidebar();
    this.paintDetail();
    this.readDetail();
  }

  /** The selected procedure's runs, read when another procedure is selected. */
  followProcedureRuns() {
    const id = this.selectedProcedure()?.id;
    if (id) this.procRuns.set({ procedure: id }, RUNS_SHOWN);
  }

  /**
   * A list of runs read from the daemon a page at a time; its page is drawn
   * again when an answer comes and it is on screen.
   * @param {"procedure" | "history"} kind
   */
  newRunList(kind) {
    return new RunList(
      (q) => (this.daemon ? this.daemon.runs(q) : Promise.reject(new Error("no daemon"))),
      () => {
        if (this.selected?.kind === kind) this.paintDetail();
      },
    );
  }

  /**
   * The plugins page (docs/spec/ui.md, Plugins), with plugin `id`'s card
   * open and in view if given. It reads `GET /plugins` each time it opens.
   * @param {string | null} id
   */
  openPlugins(id) {
    this.drawer(false);
    this.selected = { kind: "plugins" };
    this.runView = null;
    if (id) {
      this.pluginToggles.set(id, true);
      this.reveal = id;
    }
    this.paintSidebar();
    this.paintDetail();
    this.loadPlugins();
  }

  async loadPlugins() {
    const daemon = this.daemon;
    if (!daemon || this.view.state !== "connected") return;
    try {
      const list = await daemon.plugins();
      if (daemon !== this.daemon) return;
      this.plugins = list;
      this.pluginsError = null;
    } catch (e) {
      if (daemon !== this.daemon) return;
      this.pluginsError = messageOf(e);
    }
    if (this.selected?.kind === "plugins") this.paintDetail();
  }

  /** After a change to the plugins: they, and the procedures they make valid or not, again. */
  pluginsChanged() {
    this.loadPlugins();
    this.loadProcedures();
    // A plugin's manifest may name secrets.
    this.loadSecrets();
  }

  /** "Install plugin…": a folder, then what it holds, then `plugin add`. */
  async installPlugin() {
    /** @type {string | null} */
    let folder;
    /** @type {PluginCheck} */
    let check;
    try {
      folder = await rust.pickFolder();
      if (!folder) return;
      check = await rust.pluginCheck(folder);
    } catch (e) {
      snack(messageOf(e));
      return;
    }
    const from = folder;
    installDialog(check, async (trust) => {
      await rust.pluginAdd(from, trust);
      this.pluginToggles.set(check.id, true);
      this.reveal = check.id;
      this.pluginsChanged();
    });
  }

  /** Forgets the notifications page's data: another workspace, another webhook. */
  resetNotifications() {
    this.notifications = null;
    this.notificationsError = null;
    this.notifyBusy = false;
    this.testing = { os: false, webhook: false };
    this.tested = { os: null, webhook: null };
  }

  /** The notifications page (docs/spec/ui.md, Notifications); it reads them each time it opens. */
  openNotifications() {
    this.drawer(false);
    this.selected = { kind: "notifications" };
    this.runView = null;
    this.tested = { os: null, webhook: null };
    this.paintSidebar();
    this.paintDetail();
    this.loadNotifications();
  }

  async loadNotifications() {
    const daemon = this.daemon;
    if (!daemon || this.view.state !== "connected") return;
    try {
      const n = await daemon.notifications();
      if (daemon !== this.daemon) return;
      this.notifications = n;
      this.notificationsError = null;
    } catch (e) {
      if (daemon !== this.daemon) return;
      this.notificationsError = messageOf(e);
    }
    if (this.selected?.kind === "notifications") this.paintDetail();
  }

  /**
   * Changes the settings through the CLI, then reads them again; the
   * switches wait meanwhile. A refusal (an invalid `settings.toml`) shows
   * in a snackbar.
   * @param {() => Promise<void>} change
   */
  async changeNotifications(change) {
    if (this.notifyBusy) return;
    this.notifyBusy = true;
    this.paintDetail();
    try {
      await change();
    } catch (e) {
      snack(messageOf(e));
    }
    this.notifyBusy = false;
    await this.loadNotifications();
    this.paintDetail();
  }

  /**
   * A test message through the daemon; its result shows next to the button.
   * @param {"os" | "webhook"} channel
   */
  async testNotification(channel) {
    const daemon = this.daemon;
    if (!daemon || this.testing[channel]) return;
    this.testing[channel] = true;
    this.tested[channel] = null;
    this.paintDetail();
    /** @type {import("./notifications.js").TestResult} */
    let r;
    try {
      await daemon.testNotification(channel);
      r = { ok: true, text: t(channel === "os" ? "notifications.tested_os" : "notifications.tested_webhook") };
    } catch (e) {
      r = { ok: false, text: messageOf(e) };
    }
    if (daemon !== this.daemon) return;
    this.testing[channel] = false;
    this.tested[channel] = r;
    if (this.selected?.kind === "notifications") this.paintDetail();
  }

  /**
   * The Runs page (docs/spec/ui.md, Runs). "All runs" keeps the last
   * filters; a procedure's "Show all N runs" shows all of its runs; "← Runs"
   * comes back to the rows and the place the user left.
   * @param {{ procedure?: string, back?: boolean }} [o]
   */
  openHistory(o = {}) {
    this.drawer(false);
    if (o.procedure !== undefined) this.historyFilter = { procedure: o.procedure, statuses: [], range: "all" };
    if (!o.back) {
      this.history.set(queryOf(this.historyFilter, Date.now()), PAGE);
      this.historyScroll = 0;
    }
    this.selected = { kind: "history" };
    this.runView = null;
    this.paintSidebar();
    this.paintDetail();
    $("#detail").scrollTop = this.historyScroll;
  }

  /** The Approvals page (docs/spec/ui.md, Approvals); it asks the CLI each time it opens. */
  openApprovals() {
    this.drawer(false);
    this.selected = { kind: "approvals" };
    this.runView = null;
    this.paintSidebar();
    this.paintDetail();
    this.loadApprovals();
  }

  /** `approvals --json`: for the page and the procedure page's "Approved … · Revoke". */
  async loadApprovals() {
    const ws = this.ws;
    try {
      const l = await rust.approvalsList();
      if (ws !== this.ws) return;
      this.approvalList = l;
      this.approvalsError = null;
    } catch (e) {
      if (ws !== this.ws) return;
      this.approvalsError = messageOf(e);
    }
    if (this.selected?.kind === "approvals" || this.selected?.kind === "procedure") this.paintDetail();
  }

  /**
   * Takes back a procedure's approval, which cancels its open runs; it asks
   * first unless the entry is unused and cancels nothing.
   * @param {ProcedureApproval} a
   */
  revokeApproval(a) {
    const revoke = async () => {
      await rust.approvalsRevoke(a.procedure, null);
      await this.loadApprovals();
      this.loadProcedures();
    };
    const runs = this.runs ?? [];
    const plans = (this.approvalList?.plans ?? []).some((p) => p.procedure === a.procedure);
    if (revokeAsks(a, runs)) revokeDialog(a, openRunsOf(runs, a.procedure), plans, revoke);
    else revoke().catch((e) => snack(messageOf(e)));
  }

  /**
   * Forgets a stored plan; it asks first while the plan is in use.
   * @param {StoredPlan} p
   */
  forgetPlan(p) {
    const forget = async () => {
      await rust.approvalsRevoke(p.procedure, p.step);
      await this.loadApprovals();
    };
    if (p.in_use) forgetPlanDialog(p, forget);
    else forget().catch((e) => snack(messageOf(e)));
  }

  /** The About page (docs/spec/ui.md, About). */
  openAbout() {
    this.drawer(false);
    this.selected = { kind: "about" };
    this.runView = null;
    this.paintSidebar();
    this.paintDetail();
    if (this.system !== null) return;
    rust
      .systemName()
      .then((name) => {
        this.system = name;
        if (this.selected?.kind === "about") this.paintDetail();
      })
      .catch((e) => snack(messageOf(e)));
  }

  /** Opens a page in the browser. @param {AppLink} link */
  openLink(link) {
    rust.openLink(link).catch((e) => snack(messageOf(e)));
  }

  /** The Daemon page (docs/spec/ui.md, Daemon page); it asks the CLI each time it opens. */
  openDaemonPage() {
    this.drawer(false);
    this.selected = { kind: "daemon" };
    this.runView = null;
    this.paintSidebar();
    this.paintDetail();
    this.loadDaemonPage();
    this.startLog();
  }

  /** The Daemon page's Log section, empty: one per open workspace. */
  newLogView() {
    return new LogView({
      keep: (mb) =>
        rust
          .daemonLogKeep(mb)
          .then(() => this.readLog(false))
          .catch((e) => snack(messageOf(e))),
      open: () => rust.openPath(".thymbra/daemon.log").catch((e) => snack(messageOf(e))),
      clear: () =>
        clearLogDialog(async () => {
          await rust.daemonLogClear();
          await this.readLog(false);
        }),
      more: () => {
        this.daemonLog.wanted += MORE_LINES;
        this.readLog(true);
      },
    });
  }

  /**
   * Reads the log now, then every 2 s while the Daemon page shows and the
   * window can be seen, in front or not (not minimized, not in the tray).
   */
  startLog() {
    this.stopLog();
    this.readLog(this.daemonLog.cursor === null);
    this.logTimer = setInterval(() => {
      if (this.selected?.kind !== "daemon") return this.stopLog();
      if (document.hidden) return;
      this.readLog(false);
    }, POLL_MS);
  }

  stopLog() {
    if (this.logTimer !== null) clearInterval(this.logTimer);
    this.logTimer = null;
  }

  /**
   * `daemon log --json`: with `full`, the last lines in place of those
   * shown; otherwise the lines after the cursor (all of them again if the
   * log was turned over or cleared). One read at a time; one asked for
   * meanwhile follows it.
   * @param {boolean} full
   */
  async readLog(full) {
    if (this.logReading) {
      this.logPending = full || this.logPending === "full" ? "full" : "after";
      return;
    }
    const ws = this.ws;
    const state = this.daemonLog;
    const after = full ? null : state.cursor;
    this.logReading = true;
    try {
      const answer = await rust.daemonLog(state.wanted, after);
      if (ws !== this.ws || state !== this.daemonLog) return;
      state.apply(answer, after !== null);
      this.daemonLogError = null;
    } catch (e) {
      if (ws !== this.ws || state !== this.daemonLog) return;
      this.daemonLogError = messageOf(e);
    } finally {
      if (state === this.daemonLog) this.logReading = false;
    }
    if (this.selected?.kind === "daemon") this.logView.paint(state, this.daemonLogError);
    const next = this.logPending;
    this.logPending = null;
    if (next) await this.readLog(next === "full");
  }

  /** `daemon status --json`: it works also while the app is not connected. */
  async loadDaemonPage() {
    const ws = this.ws;
    try {
      const r = await rust.daemonStatus();
      if (ws !== this.ws) return;
      this.daemonReport = r;
      this.daemonReportError = null;
    } catch (e) {
      if (ws !== this.ws) return;
      this.daemonReportError = messageOf(e);
    }
    if (this.selected?.kind === "daemon") this.paintDetail();
  }

  /**
   * "Start at login". Turning it off asks first when procedures run on a
   * schedule: they run only while the daemon runs.
   * @param {boolean} on
   */
  setLogin(on) {
    if (this.loginBusy) return;
    const change = async () => {
      this.loginBusy = true;
      this.paintDetail();
      try {
        await rust.daemonLogin(on);
      } finally {
        this.loginBusy = false;
        await this.loadDaemonPage();
      }
    };
    const list = scheduled(this.procedures ?? []);
    if (!on && list.length) {
      loginOffDialog(list, change);
      return;
    }
    change().catch((e) => snack(messageOf(e)));
  }

  /**
   * "Restart daemon", on the Daemon page and the version bar: it asks, stops
   * the daemon, and the connection loop starts it again.
   * @param {number} openRuns
   */
  restartDaemon(openRuns) {
    restartDialog(openRuns, async () => {
      await rust.stopDaemon();
      this.link?.startDaemon();
    });
  }

  /** The secrets page (docs/spec/ui.md, Secrets). It reads `GET /secrets` each time it opens. */
  openSecrets() {
    this.drawer(false);
    this.selected = { kind: "secrets" };
    this.runView = null;
    this.paintSidebar();
    this.paintDetail();
    this.loadSecrets();
  }

  /**
   * Reads the secrets' names. The procedure, the run and the plugins on
   * screen use them too, for their "Set…" buttons.
   */
  async loadSecrets() {
    const daemon = this.daemon;
    if (!daemon || this.view.state !== "connected") return;
    try {
      const list = await daemon.secrets();
      if (daemon !== this.daemon) return;
      this.secretList = list;
      this.secretsError = null;
    } catch (e) {
      if (daemon !== this.daemon) return;
      this.secretsError = messageOf(e);
    }
    const kind = this.selected?.kind;
    if (kind === "secrets" || kind === "procedure") this.paintDetail();
    const run = this.runView?.run;
    if (kind === "run" && run) this.runView?.update(run);
  }

  /** @param {string[]} names those of them that have no value */
  unsetSecrets(names) {
    return unsetOf(names, this.secretList);
  }

  /**
   * Asks for a secret's value and stores it with `thymbra secret set`.
   * @param {string | null} name `null`: "Add secret…", which asks for the name too
   * @param {boolean} replace it has a value now
   */
  setSecret(name, replace = false) {
    secretDialog({
      name,
      replace,
      taken: setNames(this.secretList),
      save: async (n, value) => {
        await rust.secretSet(n, value);
        await this.loadSecrets();
        // A plugin's card says whether its secrets are set.
        if (this.selected?.kind === "plugins") this.loadPlugins();
        return this.secretList?.secrets.find((s) => s.name === n)?.place ?? null;
      },
    });
  }

  /** The selected procedure, as `GET /procedures` lists it. */
  selectedProcedure() {
    const sel = this.selected;
    return sel?.kind === "procedure" ? this.procedures?.find((x) => x.path === sel.path) : undefined;
  }

  /** Reads the selected procedure's file again, for its outline. */
  readDetail() {
    const id = this.selectedProcedure()?.id;
    if (id) this.detailRefresher?.changed(id);
  }

  /**
   * @param {Daemon} daemon
   * @param {ProcedureDetail} detail
   */
  gotDetail(daemon, detail) {
    if (daemon !== this.daemon || this.selectedProcedure()?.path !== detail.path) return;
    this.detail = detail;
    this.paintDetail();
  }

  /** "Run now": at once without inputs, else through the inputs dialog. */
  runNow() {
    const detail = this.detail;
    const daemon = this.daemon;
    const id = detail?.id;
    if (!detail?.outline || !daemon || !id) return;
    const start = async (/** @type {Record<string, string>} */ inputs) => {
      const started = await daemon.startRun(id, inputs);
      if (daemon === this.daemon) this.openRun(started.run_id, null);
    };
    if (detail.outline.inputs.length) {
      runDialog(detail.title ?? id, detail.outline.inputs, start);
      return;
    }
    this.starting = true;
    this.paintDetail();
    start({})
      .catch((e) => snack(messageOf(e)))
      .finally(() => {
        this.starting = false;
        if (this.selected?.kind === "procedure") this.paintDetail();
      });
  }

  /** Approves the selected procedure's `capabilities` (ADR-004). */
  async approveProcedure() {
    const id = this.detail?.id;
    const daemon = this.daemon;
    if (!id || !daemon || this.approving) return;
    this.approving = true;
    this.paintDetail();
    try {
      await daemon.approveProcedure(id);
    } catch (e) {
      snack(messageOf(e));
    } finally {
      this.approving = false;
    }
    // The answer of `GET /procedures` says it is approved; the `procedures`
    // event would say so too, a moment later.
    await this.loadProcedures();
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
      openProcedure: () => {
        const path = procedurePath();
        if (path) this.openProcedure(path);
        else snack(t("run.no_procedure_file"));
      },
      reviewPlugin: (plugin) => this.openPlugins(plugin),
      unsetSecrets: (names) => this.unsetSecrets(names),
      setSecret: (name) => this.setSecret(name),
      answer: (step, answer) => this.change(id, () => /** @type {Daemon} */ (this.daemon).answer(id, step, answer)),
      cancel: () => this.change(id, () => /** @type {Daemon} */ (this.daemon).cancel(id)),
      back: this.fromHistory ? () => this.openHistory({ back: true }) : null,
    };
  }

  /**
   * A change to run `id`, such as an approval. A refusal is said in a
   * snackbar; one that says the run moved on (`409`) reads it again.
   * Either way the run is read again soon: its events say how it changed.
   * @param {string} id
   * @param {() => Promise<void>} call
   */
  async change(id, call) {
    if (!this.daemon) throw new Error(t("daemon.not_connected"));
    try {
      await call();
    } catch (e) {
      snack(messageOf(e));
      if (e instanceof HttpError && e.status === 409) this.refresher?.changed(id);
      throw e;
    }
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
      this.followProcedureRuns();
      const made = this.created && list.find((p) => p.path === this.created);
      if (made) {
        this.created = null;
        this.openProcedure(made.path);
        return;
      }
      this.paintSidebar();
      if (this.selected?.kind !== "run") {
        this.paintDetail();
        // The file may have changed: its outline too.
        this.readDetail();
      }
    } catch {
      // The link notices a daemon that is gone; nothing to add here.
    }
  }

  /** "New procedure" (docs/spec/ui.md, New procedure). */
  newProcedure() {
    newProcedureDialog(takenIds(this.procedures ?? []), async (id, title) => {
      const path = await rust.newProcedure(id, title);
      // The CLI told the daemon, which reads the file again; the list opens it.
      this.created = path;
      rust.openPath(path).catch((e) => snack(messageOf(e)));
      this.loadProcedures();
    });
  }

  /**
   * A waiting step chosen in the tray's menu: its run at that step, or for
   * a procedure approval, the procedure.
   * @param {string} key from `trayKey`
   */
  openFromTray(key) {
    const { run, step } = parseTrayKey(key);
    if (step) return this.openRun(run, step);
    const id = this.runs?.find((r) => r.run_id === run)?.procedure_id;
    const path = this.procedures?.find((p) => p.id === id)?.path;
    if (path) this.openProcedure(path);
    else this.openRun(run, null);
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
    const settings = h(
      "button",
      {
        class: "icon-btn",
        "aria-label": t("settings.open"),
        title: t("settings.open"),
        "aria-haspopup": "menu",
        onclick: () => this.settingsMenu(settings),
      },
      icon("settings"),
    );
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
      h("button", { class: "daemon", id: "daemon", type: "button", onclick: () => this.openDaemonPage() }),
      theme,
      settings,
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
    popup(anchor, list);
  }

  /**
   * The settings menu (docs/spec/ui.md, App settings): "Keep running in
   * the tray", off on a desktop without a tray, "Plugins…", "Secrets…",
   * "Notifications…", "Approvals…" and "Daemon…"; then "About…" and
   * "Feedback", which opens the repository's issues in the browser.
   * @param {HTMLElement} anchor
   */
  settingsMenu(anchor) {
    if (closeMenu()) return;
    const on = this.closeToTray && this.tray;
    const sw = h("span", { class: `switch${on ? " on" : ""}`, "aria-hidden": "true" });
    const item = h(
      "button",
      {
        class: "menu-item",
        role: "menuitemcheckbox",
        "aria-checked": String(on),
        disabled: !this.tray,
        // It stays open: the switch shows the change.
        onclick: () => this.setCloseToTray(!this.closeToTray, item, sw),
      },
      h(
        "span",
        { class: "txt" },
        h("span", { class: "l1" }, t("settings.tray")),
        h("span", { class: "l2" }, t(this.tray ? "settings.tray_hint" : "settings.no_tray")),
      ),
      sw,
    );
    popup(
      anchor,
      h(
        "ul",
        { class: "menu", id: "menu", role: "menu" },
        h("li", { class: "menu-h", role: "presentation" }, t("settings.heading")),
        h("li", { role: "none" }, item),
        h("li", { class: "menu-sep", role: "separator" }),
        h(
          "li",
          { role: "none" },
          h(
            "button",
            { class: "menu-item", role: "menuitem", onclick: () => (closeMenu(), this.openPlugins(null)) },
            icon("extension"),
            h("span", { class: "txt" }, t("settings.plugins")),
          ),
        ),
        h(
          "li",
          { role: "none" },
          h(
            "button",
            { class: "menu-item", role: "menuitem", onclick: () => (closeMenu(), this.openSecrets()) },
            icon("key"),
            h("span", { class: "txt" }, t("settings.secrets")),
          ),
        ),
        h(
          "li",
          { role: "none" },
          h(
            "button",
            { class: "menu-item", role: "menuitem", onclick: () => (closeMenu(), this.openNotifications()) },
            icon("notifications"),
            h("span", { class: "txt" }, t("settings.notifications")),
          ),
        ),
        h(
          "li",
          { role: "none" },
          h(
            "button",
            { class: "menu-item", role: "menuitem", onclick: () => (closeMenu(), this.openApprovals()) },
            icon("verified_user"),
            h("span", { class: "txt" }, t("settings.approvals")),
          ),
        ),
        h(
          "li",
          { role: "none" },
          h(
            "button",
            { class: "menu-item", role: "menuitem", onclick: () => (closeMenu(), this.openDaemonPage()) },
            icon("dns"),
            h("span", { class: "txt" }, t("settings.daemon")),
          ),
        ),
        h("li", { class: "menu-sep", role: "separator" }),
        h(
          "li",
          { role: "none" },
          h(
            "button",
            { class: "menu-item", role: "menuitem", onclick: () => (closeMenu(), this.openAbout()) },
            icon("info"),
            h("span", { class: "txt" }, t("settings.about")),
          ),
        ),
        h(
          "li",
          { role: "none" },
          h(
            "button",
            { class: "menu-item", role: "menuitem", title: t("settings.feedback_title"), onclick: () => (closeMenu(), this.openLink("issues")) },
            icon("feedback"),
            h("span", { class: "txt" }, t("settings.feedback")),
            icon("open_in_new"),
          ),
        ),
      ),
    );
  }

  /**
   * @param {boolean} on
   * @param {HTMLElement} item
   * @param {HTMLElement} sw
   */
  async setCloseToTray(on, item, sw) {
    const show = (/** @type {boolean} */ v) => {
      item.setAttribute("aria-checked", String(v));
      sw.classList.toggle("on", v);
    };
    show(on);
    try {
      await rust.setCloseToTray(on);
      this.closeToTray = on;
    } catch (e) {
      show(this.closeToTray);
      snack(messageOf(e));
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
      const openRuns = v.status.open_runs;
      bars.push(
        bar(
          "",
          "info",
          t("bar.version", { daemon: v.conn.version, app: this.appVersion }),
          h("button", { class: "btn text", onclick: () => this.restartDaemon(openRuns) }, t("action.restart_daemon")),
        ),
      );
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
      newProcedure: () => this.newProcedure(),
      openHistory: () => this.openHistory(),
    });
    this.feed.update(this.runs);
  }

  // ---------- Detail ----------

  /** The detail of a procedure, the plugins page or the placeholder; a run draws its own. */
  paintDetail() {
    const detail = $("#detail");
    if (this.selected?.kind === "plugins") return this.paintPlugins(detail);
    if (this.selected?.kind === "secrets") return this.paintSecrets(detail);
    if (this.selected?.kind === "notifications") return this.paintNotifications(detail);
    if (this.selected?.kind === "daemon") return this.paintDaemonPage(detail);
    if (this.selected?.kind === "history") return this.paintHistory(detail);
    if (this.selected?.kind === "approvals") return this.paintApprovals(detail);
    if (this.selected?.kind === "about") return this.paintAbout(detail);
    const p = this.selectedProcedure();
    if (!p) {
      detail.replaceChildren(
        this.procedures?.length === 0
          ? this.emptyCard()
          : h("div", { class: "placeholder" }, icon("description"), h("p", {}, t("detail.choose"))),
      );
      return;
    }
    paintProcedure(detail, {
      info: p,
      // An answer for an earlier version of the list's entry still fits: same file.
      detail: this.detail?.path === p.path ? this.detail : null,
      runs: this.procRuns.query?.procedure === p.id ? this.procRuns.runs : null,
      total: this.procRuns.total,
      starting: this.starting,
      approving: this.approving,
      openEditor: () => rust.openPath(p.path).catch((e) => snack(messageOf(e))),
      runNow: () => this.runNow(),
      approve: () => this.approveProcedure(),
      openRun: (run) => this.openRun(run, null),
      showAll: () => this.openHistory({ procedure: p.id ?? undefined }),
      approval: p.state === "ok" ? approvalOf(this.approvalList, p.id) : null,
      revoke: (a) => this.revokeApproval(a),
      unsetSecrets: (names) => this.unsetSecrets(names),
      setSecret: (name) => this.setSecret(name),
    });
  }

  /** @param {HTMLElement} detail */
  paintPlugins(detail) {
    paintPlugins(detail, {
      list: this.plugins,
      error: this.pluginsError,
      toggled: (id) => this.pluginToggles.get(id),
      toggle: (id, open) => this.pluginToggles.set(id, open),
      install: () => this.installPlugin(),
      trust: (p) =>
        trustDialog(p, async () => {
          await rust.pluginTrust(p.id);
          this.pluginsChanged();
        }),
      untrust: (p) =>
        untrustDialog(p, async () => {
          await rust.pluginUntrust(p.id);
          this.pluginsChanged();
        }),
      remove: (p) =>
        removeDialog(p, async () => {
          await rust.pluginRemove(p.id);
          this.pluginToggles.delete(p.id);
          this.pluginsChanged();
        }),
      openFolder: (p) => rust.openPath(p.path).catch((e) => snack(messageOf(e))),
      setSecret: (name) => this.setSecret(name),
      openProcedure: (path) => this.openProcedure(path),
      openRun: (run, step) => this.openRun(run, step),
    });
    const id = this.reveal;
    if (id && this.plugins?.plugins.some((p) => p.id === id)) {
      this.reveal = null;
      revealPlugin(detail, id);
    }
  }

  /** @param {HTMLElement} detail */
  paintSecrets(detail) {
    paintSecrets(detail, {
      list: this.secretList,
      error: this.secretsError,
      add: () => this.setSecret(null),
      set: (name) => this.setSecret(name),
      replace: (s) => this.setSecret(s.name, true),
      remove: (s) =>
        removeSecretDialog(s, async () => {
          await rust.secretRemove(s.name);
          await this.loadSecrets();
        }),
    });
  }

  /** @param {HTMLElement} detail */
  paintNotifications(detail) {
    const n = this.notifications;
    paintNotifications(detail, {
      settings: n,
      error: this.notificationsError,
      busy: this.notifyBusy,
      testing: this.testing,
      tested: this.tested,
      turn: (on) => this.changeNotifications(() => rust.notificationsTurn(on)),
      setEvent: (event, on) =>
        this.changeNotifications(() => rust.notificationsEvents(withEvent(n?.notify_on ?? [], event, on))),
      test: (channel) => this.testNotification(channel),
      openConfig: () => rust.openPath("thymbra.toml").catch((e) => snack(messageOf(e))),
    });
  }

  /** @param {HTMLElement} detail */
  paintApprovals(detail) {
    paintApprovals(detail, {
      list: this.approvalList,
      error: this.approvalsError,
      revoke: (a) => this.revokeApproval(a),
      forget: (p) => this.forgetPlan(p),
      openProcedure: (id) => {
        const path = this.procedures?.find((p) => p.id === id)?.path;
        if (path) this.openProcedure(path);
      },
    });
  }

  /** @param {HTMLElement} detail */
  paintHistory(detail) {
    const h = this.history;
    paintHistory(detail, {
      runs: h.runs,
      total: h.total,
      more: h.next !== null,
      procedures: this.procedures ?? [],
      withRuns: h.procedures,
      retentionDays: this.view.state === "connected" ? (this.view.status.retention_days ?? null) : null,
      filter: this.historyFilter,
      now: Date.now(),
      setFilter: (f) => {
        this.historyFilter = f;
        h.set(queryOf(f, Date.now()), PAGE);
        this.paintDetail();
      },
      showMore: () => h.more(PAGE),
      openRun: (run) => this.openRun(run, null),
    });
  }

  /** @param {HTMLElement} detail */
  paintAbout(detail) {
    const v = this.view;
    paintAbout(detail, {
      app: this.appVersion,
      daemon: v.state === "connected" ? v.conn.version : null,
      system: this.system,
      copy: (text) =>
        navigator.clipboard
          .writeText(text)
          .then(() => snack(t("about.copied")))
          .catch((e) => snack(messageOf(e))),
      open: (link) => this.openLink(link),
    });
  }

  /** @param {HTMLElement} detail */
  paintDaemonPage(detail) {
    paintDaemonPage(detail, {
      report: this.daemonReport,
      error: this.daemonReportError,
      busy: this.loginBusy,
      login: (on) => this.setLogin(on),
      restart: (openRuns) => this.restartDaemon(openRuns),
      log: this.logView,
    });
    this.logView.paint(this.daemonLog, this.daemonLogError);
  }

  /** The detail while the workspace has no procedures (docs/spec/ui.md, Window). */
  emptyCard() {
    return h(
      "div",
      { class: "placeholder empty-list" },
      icon("description"),
      h("h2", {}, t("empty.title")),
      h("p", {}, ...inlineCode(t("empty.text"))),
      h(
        "div",
        { class: "btn-row" },
        h("button", { class: "btn filled", onclick: () => this.newProcedure() }, icon("note_add"), t("action.new_procedure")),
        h(
          "button",
          { class: "btn outlined", onclick: () => rust.openPath("procedures").catch((e) => snack(messageOf(e))) },
          icon("folder_open"),
          t("action.open_procedures"),
        ),
        h(
          "button",
          { class: "btn text", onclick: () => rust.openLink("guide").catch((e) => snack(messageOf(e))) },
          icon("open_in_new"),
          t("action.guide"),
        ),
      ),
    );
  }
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
