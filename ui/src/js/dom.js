// @ts-check
// Small DOM helpers. Text from files and from the daemon always goes in as
// text (`textContent`), never as HTML.

/**
 * The element `sel` finds; throws if there is none, since the page is ours.
 * @template {Element} [T=HTMLElement]
 * @param {string} sel
 * @param {ParentNode} [root]
 * @returns {T}
 */
export function $(sel, root = document) {
  const el = root.querySelector(sel);
  if (!el) throw new Error(`no element ${sel}`);
  return /** @type {T} */ (el);
}

/** @typedef {Node | string | number | null | undefined | false | Child[]} Child */

/**
 * Makes an element. In `props`, `class` sets the class names, `dataset` the
 * `data-*` attributes, a function under `on<event>` listens to `<event>`,
 * and `hidden` / `disabled` set those properties; anything else is an
 * attribute (`false`, `null` and `undefined` leave it out).
 * @template {keyof HTMLElementTagNameMap} K
 * @param {K} tag
 * @param {Record<string, unknown>} [props]
 * @param {...Child} children
 * @returns {HTMLElementTagNameMap[K]}
 */
export function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === false || value === null || value === undefined) continue;
    if (key === "class") el.className = String(value);
    else if (key === "dataset") Object.assign(el.dataset, value);
    else if (key === "hidden" || key === "disabled") Reflect.set(el, key, Boolean(value));
    else if (key.startsWith("on") && typeof value === "function") {
      el.addEventListener(key.slice(2), /** @type {EventListener} */ (value));
    } else el.setAttribute(key, value === true ? "" : String(value));
  }
  el.append(...flat(children));
  return el;
}

/** @param {Child[]} children @returns {(Node | string)[]} */
function flat(children) {
  /** @type {(Node | string)[]} */
  const out = [];
  for (const c of children) {
    if (c === null || c === undefined || c === false) continue;
    if (Array.isArray(c)) out.push(...flat(c));
    else out.push(typeof c === "number" ? String(c) : c);
  }
  return out;
}

/**
 * A Material Symbols icon, hidden from screen readers.
 * @param {string} name one of the icons in fonts/README.md
 * @param {string} [cls]
 */
export function icon(name, cls = "") {
  return h("span", { class: `icon ${cls}`.trim(), "aria-hidden": "true" }, name);
}

const SVG = "http://www.w3.org/2000/svg";

/**
 * The round shape of Thymbra's mark (a five-lobed flower), as an SVG path.
 * @param {number} cx @param {number} cy @param {number} r @param {number} amp @param {number} lobes
 */
function blob(cx, cy, r, amp, lobes, points = 120) {
  let d = "";
  for (let i = 0; i < points; i++) {
    const a = (i / points) * Math.PI * 2 - Math.PI / 2;
    const rr = r + amp * Math.cos(lobes * (a + Math.PI / 2));
    d += `${i ? "L" : "M"}${(cx + rr * Math.cos(a)).toFixed(2)} ${(cy + rr * Math.sin(a)).toFixed(2)}`;
  }
  return `${d}Z`;
}

/** The brand: the mark and the name. */
export function brand() {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", "0 0 32 32");
  svg.setAttribute("aria-hidden", "true");
  const flower = document.createElementNS(SVG, "path");
  flower.setAttribute("d", blob(16, 16, 11.5, 3.4, 5));
  flower.setAttribute("fill", "var(--md-sys-color-primary)");
  const centre = document.createElementNS(SVG, "circle");
  for (const [k, v] of [["cx", "16"], ["cy", "16"], ["r", "4.2"], ["fill", "var(--md-sys-color-primary-container)"]]) {
    centre.setAttribute(k, v);
  }
  svg.append(flower, centre);
  return h("div", { class: "brand" }, svg, h("span", {}, "Thymbra"));
}

/** The turning "cookie" of M3 Expressive's shapes: something runs. */
export function cookie() {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("class", "spin");
  svg.setAttribute("viewBox", "0 0 34 34");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", blob(17, 17, 13.2, 1.6, 9));
  path.setAttribute("fill", "currentColor");
  svg.append(path);
  return svg;
}

/**
 * Text with its `code` spans as `<code>`, the rest as text: messages and
 * step descriptions write names that way.
 * @param {string} text
 * @returns {(Node | string)[]}
 */
export function inlineCode(text) {
  return text.split("`").map((part, i) => (i % 2 ? h("code", {}, part) : part));
}

/**
 * Draws `el` without its transitions, for a view built from the current
 * state (ADR-010): the class comes off after two frames.
 * @param {HTMLElement} el
 */
export function mount(el) {
  el.classList.add("mounting");
  requestAnimationFrame(() => requestAnimationFrame(() => el.classList.remove("mounting")));
}

let snackTimer = 0;

/** A short message at the bottom of the window. @param {string} text */
export function snack(text) {
  const el = $("#snackbar");
  el.textContent = text;
  el.classList.add("show");
  clearTimeout(snackTimer);
  snackTimer = window.setTimeout(() => el.classList.remove("show"), 4000);
}
