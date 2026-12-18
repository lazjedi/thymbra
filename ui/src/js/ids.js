// @ts-check
// A new procedure's id (docs/spec/ui.md, New procedure): the one suggested
// from its name, and the CLI's rule for it. No DOM, so `node --test`
// checks it.

/** The core's rule (`is_procedure_id`): `[a-z0-9][a-z0-9-]{0,63}`. */
const ID = /^[a-z0-9][a-z0-9-]{0,63}$/;
const MAX = 64;

/**
 * An id from a name: its letters without accents, in lowercase, with every
 * other run of characters as one `-`. "Weekly backup" gives `weekly-backup`,
 * "Günlük yedek" gives `gunluk-yedek`.
 * @param {string} name
 */
export function suggestId(name) {
  return (
    name
      // Turkish dotless and dotted I: no accent to take away.
      .replace(/[ıİ]/g, "i")
      .normalize("NFKD")
      .replace(/\p{M}/gu, "")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+/, "")
      .slice(0, MAX)
      .replace(/-+$/, "")
  );
}

/**
 * Why `id` cannot be a new procedure's id, or `null` if it can.
 * - `empty`;
 * - `invalid`: against the CLI's rule;
 * - `taken`: a procedure has that id, or the file `procedures/<id>.md` is there.
 * @param {string} id
 * @param {Set<string>} taken
 * @returns {"empty" | "invalid" | "taken" | null}
 */
export function idProblem(id, taken) {
  if (id === "") return "empty";
  if (!ID.test(id)) return "invalid";
  return taken.has(id) ? "taken" : null;
}

/**
 * The ids a new procedure cannot have: those of the procedures, and the
 * names of their files.
 * @param {ProcedureInfo[]} procedures
 */
export function takenIds(procedures) {
  /** @type {Set<string>} */
  const taken = new Set();
  for (const p of procedures) {
    if (p.id) taken.add(p.id);
    const file = p.path.split(/[\\/]/).pop() ?? "";
    if (file.endsWith(".md")) taken.add(file.slice(0, -3));
  }
  return taken;
}
