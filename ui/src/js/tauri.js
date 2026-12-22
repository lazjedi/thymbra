// @ts-check
// The app's Rust side (ui/src-tauri/src/commands.rs). A command that fails
// rejects with a string, except `connection`, which rejects with a `Problem`.

/**
 * @template T
 * @param {string} cmd
 * @param {Record<string, unknown>} [args]
 * @returns {Promise<T>}
 */
function invoke(cmd, args) {
  return window.__TAURI__.core.invoke(cmd, args);
}

/** @returns {Promise<Startup>} */
export const startup = () => invoke("startup");

/** @param {string} dir @returns {Promise<Opened>} */
export const openWorkspace = (dir) => invoke("open_workspace", { dir });

/** The OS's folder picker; `null` when cancelled. @returns {Promise<string | null>} */
export const pickFolder = () => invoke("pick_folder");

/** `thymbra init` for the open folder. @returns {Promise<Opened>} */
export const initWorkspace = () => invoke("init_workspace");

/** @returns {Promise<Connection>} */
export const connection = () => invoke("connection");

/** @returns {Promise<void>} */
export const startDaemon = () => invoke("start_daemon");

/** A path relative to the workspace, opened with the OS's default app. @param {string} path @returns {Promise<void>} */
export const openPath = (path) => invoke("open_path", { path });

/** @param {Theme} theme @returns {Promise<void>} */
export const setTheme = (theme) => invoke("set_theme", { theme });

/**
 * `thymbra new <id> --title <title>`. Resolves the new file's path, relative
 * to the workspace.
 * @param {string} id
 * @param {string} title
 * @returns {Promise<string>}
 */
export const newProcedure = (id, title) => invoke("new_procedure", { id, title });

// The plugins page's changes (docs/spec/ui.md, Plugins): `thymbra plugin …`.

/**
 * What installing the plugin in `folder` would install; nothing is copied.
 * @param {string} folder
 * @returns {Promise<PluginCheck>}
 */
export const pluginCheck = (folder) => invoke("plugin_check", { folder });

/** `plugin add <folder> [--trust]`. @param {string} folder @param {boolean} trust @returns {Promise<void>} */
export const pluginAdd = (folder, trust) => invoke("plugin_add", { folder, trust });

/** @param {string} id @returns {Promise<void>} */
export const pluginTrust = (id) => invoke("plugin_trust", { id });

/** @param {string} id @returns {Promise<void>} */
export const pluginUntrust = (id) => invoke("plugin_untrust", { id });

/** `plugin rm <id> --yes`: the app asked already. @param {string} id @returns {Promise<void>} */
export const pluginRemove = (id) => invoke("plugin_remove", { id });

// The secrets page's changes (docs/spec/ui.md, Secrets): `thymbra secret …`.

/**
 * `secret set <name>`, the value on the CLI's stdin, never in its arguments.
 * @param {string} name
 * @param {string} value
 * @returns {Promise<void>}
 */
export const secretSet = (name, value) => invoke("secret_set", { name, value });

/** `secret rm <name>`: the app asked already. @param {string} name @returns {Promise<void>} */
export const secretRemove = (name) => invoke("secret_remove", { name });

// The notifications page's changes (docs/spec/ui.md, Notifications):
// `thymbra notifications …`, for every workspace.

/** `notifications on | off`. @param {boolean} on @returns {Promise<void>} */
export const notificationsTurn = (on) => invoke("notifications_turn", { on });

/**
 * `notifications events <list>`; an empty list is `none`.
 * @param {NotifyEvent[]} events
 * @returns {Promise<void>}
 */
export const notificationsEvents = (events) => invoke("notifications_events", { events });

// The Approvals page (docs/spec/ui.md, Approvals): `thymbra approvals …`
// for the open workspace.

/** `approvals --json`. @returns {Promise<ApprovalList>} */
export const approvalsList = () => invoke("approvals_list");

/**
 * `approvals revoke <procedure> --yes`, which cancels its open runs; with
 * `plan`, `--plan <step>`.
 * @param {string} procedure
 * @param {string | null} plan
 * @returns {Promise<void>}
 */
export const approvalsRevoke = (procedure, plan) => invoke("approvals_revoke", { procedure, plan });

// The Daemon page (docs/spec/ui.md, Daemon page): `thymbra daemon …` for
// the open workspace.

/** `daemon status --json`. @returns {Promise<DaemonReport>} */
export const daemonStatus = () => invoke("daemon_status");

/** "Start at login": `daemon install` or `daemon uninstall`. @param {boolean} on @returns {Promise<void>} */
export const daemonLogin = (on) => invoke("daemon_login", { on });

/** `daemon stop`, for "Restart daemon": the connection loop starts it again. @returns {Promise<void>} */
export const stopDaemon = () => invoke("stop_daemon");

/**
 * The daemon log: the last `lines` lines, or with `after`, the lines after
 * that cursor (`daemon log --json`).
 * @param {number} lines @param {string | null} after @returns {Promise<DaemonLog>}
 */
export const daemonLog = (lines, after) => invoke("daemon_log", { lines, after });

/** The log's size limit, a user setting (`daemon log --keep`). @param {number} mb @returns {Promise<void>} */
export const daemonLogKeep = (mb) => invoke("daemon_log_keep", { mb });

/** Empties the log and removes its older file (`daemon log --clear`). @returns {Promise<void>} */
export const daemonLogClear = () => invoke("daemon_log_clear");

/** Opens one of the app's links in the browser. @param {AppLink} link @returns {Promise<void>} */
export const openLink = (link) => invoke("open_link", { link });

/** The operating system, such as "Windows 11 (10.0.26200) · x64". @returns {Promise<string>} */
export const systemName = () => invoke("system_name");

/** What the tray shows. @param {import("./tray.js").TrayView} view @returns {Promise<void>} */
export const setTray = (view) => invoke("set_tray", { view });

/** "Keep running in the tray". @param {boolean} on @returns {Promise<void>} */
export const setCloseToTray = (on) => invoke("set_close_to_tray", { on });

/** After the first close's note: the window goes to the tray. @returns {Promise<void>} */
export const hideToTray = () => invoke("hide_to_tray");

/**
 * An event from the Rust side: `tray-open` (a waiting step chosen in the
 * tray's menu) or `close-hint` (the window's first close to the tray).
 * @template T
 * @param {string} name
 * @param {(payload: T) => void} handler
 */
export function listen(name, handler) {
  return window.__TAURI__.event.listen(name, (/** @type {{payload: T}} */ e) => handler(e.payload));
}
