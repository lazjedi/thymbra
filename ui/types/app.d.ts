// Types for the JavaScript in ui/src/, checked by `tsc` (ui/tsconfig.json)
// and never shipped. They are global, so a JSDoc comment names them as they
// are: `@param {ProcedureInfo} p`.

// ---------- The app's Rust side (ui/src-tauri/src/commands.rs) ----------

type Theme = "system" | "light" | "dark";

/** The pages the app opens in the browser (`Link`). */
type AppLink = "guide" | "docs" | "source" | "issues" | "license";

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
  /** "Keep running in the tray". */
  close_to_tray: boolean;
  /** The desktop has a tray; without one, closing the window quits. */
  tray: boolean;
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
    event: {
      listen<T>(name: string, handler: (event: { payload: T }) => void): Promise<() => void>;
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
  /** The workspace's `runs.retention_days`; 0: runs are kept for ever. */
  retention_days: number;
  problems: string[];
}

/** `thymbra daemon log --json`: the daemon log, read by the CLI (the Daemon page's Log). */
interface DaemonLog {
  /** `.thymbra/daemon.log`. */
  path: string;
  /** Bytes of the log and its older file. */
  size: number;
  /** The size limit, `daemon_log_mb` in `settings.toml`. */
  keep_mb: number;
  /** Oldest first, each as written: `<UTC time> <text>`, or text only for a message's next lines. With `--after`: the new ones only, unless `reset`. */
  lines: string[];
  /** Whether older lines are left (not with `--after`). */
  more: boolean;
  /** For the next read with `--after`. */
  cursor: string;
  /** The log was turned over or cleared since the cursor: `lines` are the last ones. */
  reset: boolean;
}

/** `thymbra daemon status --json`: the CLI's, not the daemon's HTTP (the Daemon page). */
interface DaemonReport {
  /** What a daemon of the CLI's version says; `null`: none answers. */
  daemon: DaemonStatus | null;
  /** Why there is no `daemon` although something runs: another version, or a core that does not answer. */
  problem: string | null;
  /** Where it is registered to start at login, e.g. `Task Scheduler task \Thymbra\daemon-…`; `null`: it is not. */
  starts_at_login: string | null;
  /** The entry runs only while the user is logged in (Linux: `loginctl enable-linger` changes that). */
  linger: boolean;
}

/** `thymbra approvals --json`: this workspace's approvals and stored plans (the Approvals page). */
interface ApprovalList {
  /** By procedure id. */
  procedures: ProcedureApproval[];
  /** By procedure id, then step id. */
  plans: StoredPlan[];
}

/** `approved`: in use; `outdated`: the capabilities changed since; `invalid`: the file has errors now; `gone`: no file has the id. */
type ApprovalState = "approved" | "outdated" | "invalid" | "gone";

interface ProcedureApproval {
  procedure: string;
  /** `null` when no valid file has the id. */
  title: string | null;
  approved_at: Timestamp | null;
  state: ApprovalState;
}

/** A `plan_approval: once` step's last approved plan. */
interface StoredPlan {
  procedure: string;
  title: string | null;
  step: string;
  step_title: string | null;
  approved_at: Timestamp;
  /** In the plan format: `summary`, `calls`, `paths`. */
  plan: unknown;
  /** An agent step of a valid procedure with `plan_approval: once`. */
  in_use: boolean;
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
  /** The schedule's time zone, e.g. `Europe/Istanbul`. */
  tz: string | null;
  next_run: Timestamp | null;
  /** In the order the validator found them. */
  diagnostics: DiagnosticInfo[];
}

/** An error or warning in a procedure file. */
interface DiagnosticInfo {
  severity: "error" | "warning";
  /** 1-based, when the problem has a place in the file. */
  line: number | null;
  /** E.g. `steps.backup.timeout`. */
  field: string | null;
  message: string;
  /** How to fix it, when the validator knows. */
  hint: string | null;
}

/** `GET /procedures/{id}` */
interface ProcedureDetail extends ProcedureInfo {
  /** The file as written. */
  source: string;
  /** What the file says; `null` when it is not valid. */
  outline: ProcedureOutline | null;
}

interface ProcedureOutline {
  missed: "skip" | "once" | "all";
  overlap: "skip" | "queue" | "allow";
  plan_approval: "per_run" | "once";
  /** The run inputs, in file order: what "Run now" asks for. */
  inputs: InputOutline[];
  /** The ceiling that approving the procedure approves (ADR-004). */
  capabilities: Capabilities;
  steps: StepOutline[];
}

/** A run input (`docs/spec/procedure-format.md`, `inputs`). */
interface InputOutline {
  name: string;
  type: "string" | "number" | "bool";
  /** `null`: a manual run must give it. */
  default: string | number | boolean | null;
}

/** `POST /runs` */
interface StartedRun {
  run_id: string;
  /** The run waits for its procedure's approval before its first step. */
  awaiting_procedure_approval: boolean;
}

interface Capabilities {
  read: string[];
  write: string[];
  hosts: string[];
  plugins: string[];
  /** Names only. */
  secrets: string[];
}

interface StepOutline extends StepDefinition {
  id: string;
  title: string;
  /** `human`, `agent` or `plugin:<id>`. */
  executor: string;
}

/**
 * A step's block as written: `${{ … }}` is not filled in, so a secret shows
 * as its name, never its value.
 */
interface StepDefinition {
  /** The Markdown around the block: a person's instructions, an agent's task. */
  description: string;
  approval: "none" | "before" | "after";
  when?: string;
  on_failure: "stop" | "continue";
  /** A human step's answers; none: the step is marked done. */
  choice?: string[];
  secrets: string[];
  /** A `plugin:shell` step's command. */
  run?: string;
  shell: boolean;
  /** An external plugin step's tool. */
  tool?: string;
  with: Record<string, unknown>;
  env: Record<string, string>;
}

type RunStatus = "pending" | "running" | "waiting" | "succeeded" | "failed" | "cancelled" | "skipped";

/** `GET /runs`: one page of runs, newest first. */
interface RunPage {
  runs: RunSummary[];
  /** Runs the query matches on every page together. */
  total: number;
  /** Give it as `before` for the next page; `null`: the last page. */
  next: string | null;
  /** Every procedure that has runs, also one whose file is gone, by id. */
  procedures: RunProcedure[];
}

interface RunProcedure {
  id: string;
  /** The title in its newest run; `null` if that cannot be read. */
  title: string | null;
}

/** A run in `GET /runs`. */
interface RunSummary {
  run_id: string;
  procedure_id: string;
  /** `schedule`, `manual`, … */
  trigger: string;
  scheduled_for: Timestamp;
  created: Timestamp | null;
  /** `null` if the log or its procedure snapshot cannot be read. */
  status: RunStatus | null;
  path: string;
  /** The procedure's title when the run started. */
  title: string | null;
  started_at: Timestamp | null;
  ended_at: Timestamp | null;
  /** What waits for a person, in run order: *Needs you*. */
  waiting: WaitingInfo[];
}

type WaitReason = "needs_input" | "needs_approval" | "needs_agent" | "interrupted";
type ApprovalSubject = "procedure" | "plan" | "plan_extension" | "before" | "after" | "plugin";

/** Never a step that waits for an agent: no person can do that work. */
interface WaitingInfo {
  /** `null`: the run waits for its procedure's approval. */
  step: string | null;
  /** The step's title, or the procedure's. */
  title: string;
  reason: Exclude<WaitReason, "needs_agent">;
  what: ApprovalSubject | null;
  /** `null` for a procedure approval. */
  since: Timestamp | null;
}

/** `GET /runs/{run}`: read again after each `appended` event of the run. */
interface RunInfo extends RunSummary {
  /** Empty if `state_error` is set. */
  steps: StepInfo[];
  warnings: string[];
  end_reason: string | null;
  /** Why the state could not be computed; the events are there anyway. */
  state_error: string | null;
  /** Occurrences skipped while this run was open (`overlap: skip`). */
  skipped_occurrences: number;
  /**
   * Occurrences missed while the daemon did not run: those a `run_skipped`
   * record notes (`missed: skip`), or those before a late run (`missed: once`).
   */
  missed: MissedInfo | null;
  events: EventInfo[];
}

type StepState =
  | "pending"
  | "running"
  | "waiting"
  | "claimed"
  | "retry_scheduled"
  | "succeeded"
  | "failed"
  | "skipped";

interface StepInfo {
  id: string;
  title: string;
  executor: string;
  /** In words for the CLI, e.g. `failed (tool_error)`; the UI reads `state`. */
  status: string;
  state: StepState;
  /** Why it waits, failed or was skipped, e.g. `needs_approval`, `tool_error`, `condition`. */
  reason?: string;
  /** What a `needs_approval` wait is for. */
  what?: ApprovalSubject;
  /** When the state last changed. */
  since?: Timestamp;
  /** When its latest attempt started. */
  started_at?: Timestamp;
  retry_at?: Timestamp;
  /** The latest attempt (0: none yet). */
  attempt: number;
  outputs: Record<string, unknown>;
  /** The latest failure message. */
  message: string | null;
  /** Relative to the run's sidecar folder. */
  output_file: string | null;
  /** The agent that holds the step. */
  agent?: string;
  /** The plan its agent submitted (`docs/spec/interfaces.md`, *Plan format*). */
  plan?: unknown;
  plan_approved: boolean;
  /** Calls and paths to add to the approved plan (`what: plan_extension`). */
  extension?: unknown;
  /** The result an `approval: after` gate waits on. */
  review?: { outputs: Record<string, unknown>; output_file: string | null };
  /** Its agent's `call_tool` calls, in order. */
  calls: CallInfo[];
  /** Its block in the run's procedure snapshot, as written. */
  definition: StepDefinition;
  /**
   * `definition` with the values known so far in its `${{ … }}`; secrets
   * and values not known yet stay as written.
   */
  filled: StepDefinition;
}

interface MissedInfo {
  count: number;
  first: Timestamp;
  last: Timestamp;
}

/** A `call_tool` call, from its `tool_called` event. */
interface CallInfo {
  at: Timestamp;
  plugin: string;
  tool: string;
  /** As the agent sent them, secrets masked. */
  args: unknown;
  status: "ok" | "error" | "denied";
  duration_ms: number;
  message: string | null;
  output_file: string | null;
}

/** An event of the run log, as written there. */
interface EventInfo {
  seq: number;
  at: Timestamp;
  /** The event's fields, with its `type`. */
  event: { type: string } & Record<string, unknown>;
}

// ---------- Plugins (`GET /plugins`) ----------

/** The workspace's external plugins and the built-in ones. */
interface PluginList {
  /** In id order. */
  plugins: PluginInfo[];
  /** `shell`, `http`, `notify`, `git`. */
  built_in: string[];
}

type PluginTrust = "trusted" | "not_trusted" | "changed" | "broken";

/** An external plugin in `plugins/<id>/` (ADR-014). */
interface PluginInfo {
  id: string;
  /** `plugins/<id>`, relative to the workspace. */
  path: string;
  /** `changed`: trusted once, but another version or other files now. */
  trust: PluginTrust;
  /** Why a `broken` plugin cannot be used. */
  problem: string | null;
  /** `null` when the manifest cannot be read. */
  manifest: ManifestInfo | null;
  /** The valid procedures that name it, in path order. */
  used_by: PluginUse[];
  /** Steps of open runs that wait because it is not trusted. */
  waiting: PluginWait[];
}

/** A manifest, as a person deciding to trust it needs it. */
interface ManifestInfo {
  version: string;
  /** The program and its arguments, started in the plugin folder. */
  command: string[];
  secrets: PluginSecret[];
  /** The launch arguments each capability is passed on as; empty: not passed on. */
  passes: { read: string[]; write: string[]; hosts: string[] };
}

/** Never a value (ADR-008). */
interface PluginSecret {
  name: string;
  /** The environment variable the server gets it in. */
  env: string | null;
  /** The user has a value for it. */
  set: boolean;
}

interface PluginUse {
  id: string;
  title: string;
  path: string;
  /** Its steps with `executor: plugin:<id>`; empty: only `capabilities.plugins` names it. */
  steps: string[];
}

interface PluginWait {
  run_id: string;
  procedure_id: string;
  step: string;
  title: string;
  since: Timestamp | null;
}

/** `thymbra plugin add <folder> --dry-run --json`. */
interface PluginCheck {
  id: string;
  manifest: ManifestInfo;
}

// ---------- Secrets (`GET /secrets`) ----------

/** The user's secrets by name, never a value (ADR-008). */
interface SecretList {
  /** In name order; some may be used only in other workspaces. */
  secrets: SecretEntry[];
  /** Names this workspace uses that have no value, in name order. */
  missing: SecretNeed[];
}

interface SecretEntry {
  name: string;
  place: "keychain" | "file";
  set_at: Timestamp;
  /** Who names it in this workspace. */
  used_by: SecretUse[];
}

interface SecretNeed {
  name: string;
  used_by: SecretUse[];
}

/** A valid procedure, a plugin's manifest or the webhook in `thymbra.toml`. */
interface SecretUse {
  kind: "procedure" | "plugin" | "webhook";
  /** The procedure's or plugin's id; empty for the webhook. */
  id: string;
  title: string;
  /** The procedure file, `plugins/<id>` or `thymbra.toml`. */
  path: string;
  /** A procedure's steps that read it; empty: only its `capabilities.secrets`. */
  steps: string[];
}

// ---------- Notifications (`GET /notifications`) ----------

/** A run change that can give a notification. */
type NotifyEvent = "waiting" | "failed" | "succeeded" | "cancelled";

/** The user's notification settings and the workspace's webhook. */
interface NotificationSettings {
  /** From `settings.toml`, for every workspace. */
  os_notifications: boolean;
  /** In the order of `EVENTS` in `js/notifications.js`. */
  notify_on: NotifyEvent[];
  /** Why `settings.toml` cannot be read; the defaults apply meanwhile. */
  problem: string | null;
  /** As the daemon read `thymbra.toml` when it started; `null`: none. */
  webhook: WebhookInfo | null;
}

/** A webhook without its URL. */
interface WebhookInfo {
  /** The secret that holds the URL; `null`: the URL is in `thymbra.toml`. */
  url_secret: string | null;
  /** The secret sent as a bearer token. */
  secret: string | null;
  events: NotifyEvent[];
}
