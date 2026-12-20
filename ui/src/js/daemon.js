// @ts-check
// The Daemon page's data logic, without the DOM (docs/spec/ui.md, Daemon
// page): what the page says about the daemon, and which procedures depend on
// it starting at login.

/**
 * What the page's state line says.
 * @param {DaemonReport} r
 * @returns {"running" | "problem" | "stopped"}
 */
export function daemonState(r) {
  if (r.daemon) return "running";
  return r.problem ? "problem" : "stopped";
}

/**
 * The procedures that run on a schedule, and so only while the daemon runs:
 * those with a schedule that are not invalid (one waiting for approval runs
 * once approved), by name.
 * @param {ProcedureInfo[]} procedures
 * @returns {ProcedureInfo[]}
 */
export function scheduled(procedures) {
  return procedures
    .filter((p) => p.schedule !== null && p.state !== "invalid")
    .sort((a, b) => nameOf(a).localeCompare(nameOf(b)));
}

/** @param {ProcedureInfo} p */
export function nameOf(p) {
  return p.title ?? p.id ?? p.path;
}
