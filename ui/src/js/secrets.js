// @ts-check
// The secrets page's data logic, without the DOM (docs/spec/ui.md, Secrets):
// the name rule, which names have no value, and what a name is used for.

/** The CLI's longest name (`check_name` in crates/thymbra-core/src/secrets.rs). */
const MAX_NAME = 64;

/**
 * What is wrong with a new secret's name, or `null`: `empty`, `invalid`
 * (the CLI's rule: letters, digits, `_` and `-`, at most 64) or `taken`
 * (it is set already: "Replace…" changes it).
 * @param {string} name
 * @param {Set<string>} taken the names that are set
 * @returns {null | "empty" | "invalid" | "taken"}
 */
export function nameProblem(name, taken) {
  if (name === "") return "empty";
  if (name.length > MAX_NAME || !/^[A-Za-z0-9_-]+$/.test(name)) return "invalid";
  return taken.has(name) ? "taken" : null;
}

/**
 * The names of `names` that have no value. Without the list (not read yet)
 * none, so no button offers to set what may be set.
 * @param {string[]} names
 * @param {SecretList | null} list
 */
export function unsetOf(names, list) {
  if (!list) return [];
  const set = new Set(list.secrets.map((s) => s.name));
  return [...new Set(names)].filter((n) => !set.has(n));
}

/**
 * The names that are set.
 * @param {SecretList | null} list
 */
export function setNames(list) {
  return new Set(list?.secrets.map((s) => s.name) ?? []);
}

/**
 * The procedures whose steps read the secret: they fail with
 * `missing_value` without it. The others name it for an agent's calls, a
 * plugin or the webhook.
 * @param {SecretUse[]} uses
 */
export function stepUses(uses) {
  return uses.filter((u) => u.kind === "procedure" && u.steps.length > 0);
}
