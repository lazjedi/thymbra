// @ts-check
// The "Run now" form's logic, without DOM (docs/spec/ui.md, Procedure view):
// a field per run input, filled with its default; what is missing or not a
// number; and the values as text for `POST /runs`, which converts them as
// `thymbra run --input` does (docs/spec/interfaces.md).

/** What the core reads as a number: `3`, `-2.5`, `.5`, `1e3`; not `0x10`. */
const NUMBER = /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/;

/**
 * The text a field starts with: the default, or nothing.
 * @param {InputOutline} input
 * @returns {string}
 */
export function initial(input) {
  const d = input.default;
  if (d === null || d === undefined) return input.type === "bool" ? "false" : "";
  return typeof d === "string" ? d : JSON.stringify(d);
}

/**
 * What is wrong with a field's text, or `null`:
 * - `missing`: a required input left empty (a string with a default may be empty);
 * - `number`: not a number.
 * @param {InputOutline} input
 * @param {string} text
 * @returns {"missing" | "number" | null}
 */
export function problem(input, text) {
  const required = input.default === null || input.default === undefined;
  if (input.type === "number") {
    if (text.trim() === "") return required ? "missing" : null;
    return NUMBER.test(text.trim()) ? null : "number";
  }
  if (input.type === "string") return required && text === "" ? "missing" : null;
  return null;
}

/**
 * The inputs to send: every field as text, except an empty number field,
 * which leaves its default to the core.
 * @param {InputOutline[]} inputs
 * @param {Record<string, string>} texts by input name
 * @returns {Record<string, string>}
 */
export function body(inputs, texts) {
  /** @type {Record<string, string>} */
  const out = {};
  for (const input of inputs) {
    const text = texts[input.name] ?? initial(input);
    if (input.type === "number") {
      if (text.trim() !== "") out[input.name] = text.trim();
    } else {
      out[input.name] = text;
    }
  }
  return out;
}
