// @ts-check
// The plugins page's data logic, without the DOM (docs/spec/ui.md, Plugins):
// how a plugin's trust looks, which cards start open, what its manifest does
// not hold the server to, and what removing it does to procedures.

/** The capabilities a manifest can pass on to its server, in this order. */
export const PASSED = /** @type {const} */ (["read", "write", "hosts"]);

/**
 * The badge of a trust state: its icon and its tone (a CSS class).
 * @param {PluginTrust} trust
 * @returns {{sym: string, tone: "ok" | "wait" | "error"}}
 */
export function trustLook(trust) {
  switch (trust) {
    case "trusted":
      return { sym: "check", tone: "ok" };
    case "not_trusted":
      return { sym: "block", tone: "wait" };
    case "changed":
      return { sym: "warning", tone: "wait" };
    case "broken":
      return { sym: "error", tone: "error" };
  }
}

/**
 * A card starts open when the plugin needs the person: not trusted, changed,
 * broken, or a step waits for it.
 * @param {PluginInfo} p
 */
export function startsOpen(p) {
  return p.trust !== "trusted" || p.waiting.length > 0;
}

/**
 * The capabilities its server is not held to: the manifest does not pass
 * them on as launch arguments, so the server sees none of the procedure's
 * limits there (ADR-014).
 * @param {ManifestInfo} m
 * @returns {("read" | "write" | "hosts")[]}
 */
export function notPassed(m) {
  return PASSED.filter((c) => m.passes[c].length === 0);
}

/**
 * What removing the plugin does: procedures with its steps become invalid;
 * those that only name it in `capabilities.plugins` lose their agent's calls.
 * @param {PluginInfo} p
 */
export function removeEffects(p) {
  return {
    invalid: p.used_by.filter((u) => u.steps.length > 0),
    calls: p.used_by.filter((u) => u.steps.length === 0),
  };
}

/**
 * Whether the trust button shows: a plugin that can be read and is not
 * trusted as it is now.
 * @param {PluginInfo} p
 */
export function canTrust(p) {
  return p.manifest !== null && (p.trust === "not_trusted" || p.trust === "changed");
}

/**
 * The plugin a step's executor names, `plugin:weather` → `weather`;
 * `null` for a human or an agent.
 * @param {string} executor
 */
export function pluginOf(executor) {
  return executor.startsWith("plugin:") ? executor.slice("plugin:".length) : null;
}
