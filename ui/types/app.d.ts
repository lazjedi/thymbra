// Types for the JavaScript in ui/src/, checked by `tsc` (ui/tsconfig.json)
// and never shipped. They are global, so a JSDoc comment names them as they
// are: `@param {ProcedureInfo} p`.

// ---------- The app's Rust side (ui/src-tauri/src/commands.rs) ----------

type Theme = "system" | "light" | "dark";

/** A folder as the app sees it (`workspace.rs`). */
interface WorkspaceInfo {
  root: string;
  name: string;
  exists: boolean;
  /** It has `thymbra.toml`. */
  is_workspace: boolean;
}

interface Startup {
  /** The start argument, else the last workspace; `null` on first launch. */
  workspace: WorkspaceInfo | null;
  recent: WorkspaceInfo[];
  theme: Theme;
  language: string;
  app_version: string;
  /** A note for the bar, such as an invalid `ui.toml`. */
  problem: string | null;
}

interface Opened {
  workspace: WorkspaceInfo;
  recent: WorkspaceInfo[];
  /** `ui.toml` could not be written. */
  problem: string | null;
}

/** Where the daemon listens, and the token (`daemon.rs`). */
interface Connection {
  /** `127.0.0.1:<port>` */
  http: string;
  token: string;
  version: string;
  pid: number;
}

/** Why there is no `Connection`. */
interface Problem {
  kind: "no_workspace" | "no_daemon" | "no_http" | "no_token" | "unreadable";
  message: string;
}

interface Window {
  __TAURI__: {
    core: {
      invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
    };
  };
}

// ---------- The daemon's local HTTP (docs/spec/interfaces.md) ----------

/** RFC 3339, e.g. `2026-12-17T09:00:00Z`. */
type Timestamp = string;

/** `GET /status` */
interface DaemonStatus {
  pid: number;
  version: string;
  workspace: string;
  started: Timestamp;
  http: string | null;
  /** Runs that have not ended. */
  open_runs: number;
  problems: string[];
}

/** One of `GET /procedures`. */
interface ProcedureInfo {
  /** `null` if even the id could not be read. */
  id: string | null;
  title: string | null;
  /** Relative to the workspace root. */
  path: string;
  state: "ok" | "invalid" | "needs_approval";
  schedule: string | null;
  next_run: Timestamp | null;
  /** One line each: `file:line: error: field: …` */
  diagnostics: string[];
}
