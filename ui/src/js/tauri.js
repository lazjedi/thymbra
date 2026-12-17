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
