// @ts-check
// The app's dialogs over the window (docs/spec/ui.md): "Run now" with the
// procedure's inputs, the question before cancelling a run, "New procedure",
// the note at the first close to the tray, and the plugins page's install,
// trust, untrust and remove. They use the page's one
// `<dialog id="dialog">`; Escape closes it as Cancel.

import { $, h, icon, inlineCode } from "../dom.js";
import { t, tn } from "../i18n.js";
import { messageOf } from "../connection.js";
import { idProblem, suggestId } from "../ids.js";
import { body, initial, problem } from "../inputs.js";
import { notPassed, removeEffects } from "../plugins.js";
import { manifestRows, useLine } from "./plugins.js";

/** @returns {HTMLDialogElement} */
const dialogEl = () => /** @type {HTMLDialogElement} */ ($("#dialog"));

/**
 * Asks before something that cannot be undone. Resolves `true` for OK.
 * @param {{title: string, text: string, ok: string, cancel: string}} o
 * @returns {Promise<boolean>}
 */
export function confirmDialog(o) {
  const dialog = dialogEl();
  return new Promise((resolve) => {
    let answer = false;
    const cancel = h("button", { class: "btn text", onclick: () => dialog.close() }, o.cancel);
    const ok = h(
      "button",
      {
        class: "btn filled danger",
        onclick: () => {
          answer = true;
          dialog.close();
        },
      },
      o.ok,
    );
    dialog.replaceChildren(h("h2", {}, o.title), h("p", {}, o.text), h("div", { class: "actions" }, cancel, ok));
    dialog.addEventListener("close", () => resolve(answer), { once: true });
    dialog.showModal();
    // The safe answer has the focus, so Enter does not cancel a run by accident.
    cancel.focus();
  });
}

/**
 * "Run now" for a procedure with inputs: a field each, filled with its
 * default; Run stays off while a required one is empty or a number is not
 * one. `start` makes the run; the dialog closes when it answers, and shows
 * its refusal otherwise.
 * @param {string} title the procedure's
 * @param {InputOutline[]} inputs
 * @param {(inputs: Record<string, string>) => Promise<void>} start
 */
export function runDialog(title, inputs, start) {
  const dialog = dialogEl();
  /** @type {Record<string, string>} */
  const texts = Object.fromEntries(inputs.map((i) => [i.name, initial(i)]));
  /** @type {Map<string, HTMLElement>} the error line under each field */
  const notes = new Map();
  const error = h("p", { class: "dialog-error", role: "alert", hidden: true });
  const cancel = h("button", { class: "btn text", onclick: () => dialog.close() }, t("action.cancel"));
  const ok = h("button", { class: "btn filled", type: "submit" }, icon("play_arrow"), t("action.run"));

  const check = () => {
    let fine = true;
    for (const input of inputs) {
      const p = problem(input, texts[input.name]);
      if (p) fine = false;
      const note = notes.get(input.name);
      // An empty required field says so only by its "Required" label.
      if (note) {
        note.hidden = p !== "number";
        note.textContent = p === "number" ? t("start.not_a_number") : "";
      }
    }
    ok.disabled = !fine;
    return fine;
  };

  const fields = inputs.map((input, i) => {
    const id = `input-${i}`;
    const required = input.default === null;
    const label = h(
      "label",
      { for: id },
      h("span", { class: "mono" }, input.name),
      h("span", { class: "muted" }, t(`start.type.${input.type}`)),
      required ? h("span", { class: "req" }, t("start.required")) : null,
    );
    if (input.type === "bool") {
      const box = /** @type {HTMLInputElement} */ (
        h("input", { type: "checkbox", role: "switch", class: "switch", id })
      );
      box.checked = texts[input.name] === "true";
      box.addEventListener("change", () => (texts[input.name] = String(box.checked)));
      return h("div", { class: "field bool" }, label, box);
    }
    const field = /** @type {HTMLInputElement} */ (
      h("input", {
        type: "text",
        id,
        class: "text-field",
        inputmode: input.type === "number" ? "decimal" : null,
        autocomplete: "off",
        spellcheck: "false",
      })
    );
    field.value = texts[input.name];
    field.addEventListener("input", () => {
      texts[input.name] = field.value;
      check();
    });
    const note = h("span", { class: "field-error", hidden: true });
    notes.set(input.name, note);
    return h("div", { class: "field" }, label, field, note);
  });

  const form = h(
    "form",
    {
      method: "dialog",
      onsubmit: async (/** @type {SubmitEvent} */ e) => {
        e.preventDefault();
        if (!check()) return;
        ok.disabled = cancel.disabled = true;
        error.hidden = true;
        try {
          await start(body(inputs, texts));
          dialog.close();
        } catch (err) {
          error.replaceChildren(icon("error"), h("span", {}, messageOf(err)));
          error.hidden = false;
          cancel.disabled = false;
          check();
        }
      },
    },
    h("h2", {}, t("start.title", { title })),
    h("div", { class: "fields" }, fields),
    error,
    h("div", { class: "actions" }, cancel, ok),
  );
  dialog.replaceChildren(form);
  check();
  dialog.showModal();
  const first = form.querySelector("input");
  if (first instanceof HTMLElement) first.focus();
}

/**
 * "New procedure": a name, and an id suggested from it until the user
 * changes the id. Create stays off while the name is empty or the id cannot
 * be used. `create` makes the file; the dialog closes when it answers, and
 * shows its refusal otherwise.
 * @param {Set<string>} taken ids a new procedure cannot have
 * @param {(id: string, title: string) => Promise<void>} create
 */
export function newProcedureDialog(taken, create) {
  const dialog = dialogEl();
  const error = h("p", { class: "dialog-error", role: "alert", hidden: true });
  const cancel = h("button", { class: "btn text", type: "button", onclick: () => dialog.close() }, t("action.cancel"));
  const ok = h("button", { class: "btn filled", type: "submit" }, icon("add"), t("action.create"));
  /** @param {string} id @param {string} cls */
  const field = (id, cls) =>
    /** @type {HTMLInputElement} */ (
      h("input", { type: "text", id, class: `text-field ${cls}`.trim(), autocomplete: "off", spellcheck: "false" })
    );
  const name = field("new-name", "");
  const id = field("new-id", "mono");
  const idNote = h("span", { class: "field-note muted" });
  // The id follows the name until the user writes one of their own.
  let ownId = false;

  const check = () => {
    const p = idProblem(id.value, taken);
    idNote.classList.toggle("field-error", p === "invalid" || p === "taken");
    idNote.classList.toggle("muted", !(p === "invalid" || p === "taken"));
    idNote.replaceChildren(
      ...(p === "invalid" || p === "taken"
        ? [t(`new.id_${p}`)]
        : inlineCode(t("new.file", { path: `procedures/${id.value || "…"}.md` }))),
    );
    const fine = name.value.trim() !== "" && p === null;
    ok.disabled = !fine;
    return fine;
  };
  name.addEventListener("input", () => {
    if (!ownId) id.value = suggestId(name.value);
    check();
  });
  id.addEventListener("input", () => {
    ownId = id.value !== "";
    check();
  });

  const form = h(
    "form",
    {
      method: "dialog",
      onsubmit: async (/** @type {SubmitEvent} */ e) => {
        e.preventDefault();
        if (!check()) return;
        ok.disabled = cancel.disabled = name.disabled = id.disabled = true;
        error.hidden = true;
        try {
          await create(id.value, name.value.trim());
          dialog.close();
        } catch (err) {
          error.replaceChildren(icon("error"), h("span", {}, messageOf(err)));
          error.hidden = false;
          cancel.disabled = name.disabled = id.disabled = false;
          check();
        }
      },
    },
    h("h2", {}, t("new.title")),
    h("p", {}, t("new.text")),
    h(
      "div",
      { class: "fields" },
      h("div", { class: "field" }, h("label", { for: "new-name" }, t("new.name")), name),
      h("div", { class: "field" }, h("label", { for: "new-id" }, t("new.id")), id, idNote),
    ),
    error,
    h("div", { class: "actions" }, cancel, ok),
  );
  dialog.replaceChildren(form);
  check();
  dialog.showModal();
  name.focus();
}

/**
 * The note at the first close to the tray. Resolves when it is closed, by
 * OK or Escape.
 * @returns {Promise<void>}
 */
export function trayNoteDialog() {
  const dialog = dialogEl();
  return new Promise((resolve) => {
    const ok = h("button", { class: "btn filled", onclick: () => dialog.close() }, t("action.ok"));
    dialog.replaceChildren(h("h2", {}, t("tray_note.title")), h("p", {}, t("tray_note.text")), h("div", { class: "actions" }, ok));
    dialog.addEventListener("close", () => resolve(), { once: true });
    dialog.showModal();
    ok.focus();
  });
}

/**
 * A dialog for one change that the user asks for and that may fail, such as
 * trusting a plugin: `act` makes it; the dialog closes when it answers, and
 * shows its refusal otherwise. The safe answer has the focus.
 * @param {object} o
 * @param {string} o.title
 * @param {import("../dom.js").Child[]} o.body
 * @param {string} o.ok
 * @param {string} o.okIcon
 * @param {boolean} [o.danger] the OK button in the error color
 * @param {() => Promise<void>} o.act
 */
export function actDialog(o) {
  const dialog = dialogEl();
  const error = h("p", { class: "dialog-error", role: "alert", hidden: true });
  const cancel = h("button", { class: "btn text", type: "button", onclick: () => dialog.close() }, t("action.cancel"));
  const ok = h("button", { class: `btn filled${o.danger ? " danger" : ""}`, type: "submit" }, icon(o.okIcon), o.ok);
  const form = h(
    "form",
    {
      method: "dialog",
      onsubmit: async (/** @type {SubmitEvent} */ e) => {
        e.preventDefault();
        ok.disabled = cancel.disabled = true;
        error.hidden = true;
        try {
          await o.act();
          dialog.close();
        } catch (err) {
          error.replaceChildren(icon("error"), h("span", {}, messageOf(err)));
          error.hidden = false;
          ok.disabled = cancel.disabled = false;
        }
      },
    },
    h("h2", {}, ...inlineCode(o.title)),
    h("div", { class: "dialog-body" }, o.body),
    error,
    h("div", { class: "actions" }, cancel, ok),
  );
  dialog.replaceChildren(form);
  dialog.showModal();
  cancel.focus();
}

/**
 * What trusting a plugin means (ADR-014): the same warning as
 * `thymbra plugin trust`.
 * @param {string} id
 * @param {ManifestInfo} m
 */
function trustWarning(id, m) {
  const missing = notPassed(m);
  return [
    warn("warning", t("plugins.warning", { id, version: m.version, command: m.command.join(" ") })),
    missing.length ? warn("info", t("plugins.not_passed", { list: missing.map((c) => `\`${c}\``).join(", ") })) : null,
  ];
}

/** @param {string} sym @param {string} text */
function warn(sym, text) {
  return h("p", { class: "hint" }, icon(sym), h("span", {}, inlineCode(text)));
}

/**
 * "Install plugin…", after the folder was picked: what its manifest says,
 * the warning and "Trust it now", off at first. `install` copies it.
 * @param {PluginCheck} check `plugin add --dry-run --json`
 * @param {(trust: boolean) => Promise<void>} install
 */
export function installDialog(check, install) {
  const box = /** @type {HTMLInputElement} */ (h("input", { type: "checkbox", role: "switch", class: "switch", id: "trust-now" }));
  actDialog({
    title: t("install.title", { id: check.id }),
    body: [
      h("p", {}, inlineCode(t("install.text", { id: check.id }))),
      manifestRows(null, check.manifest),
      trustWarning(check.id, check.manifest),
      h(
        "div",
        { class: "field bool" },
        h("label", { for: "trust-now" }, h("span", {}, t("install.trust_now")), h("span", { class: "muted" }, t("install.trust_hint"))),
        box,
      ),
    ],
    ok: t("action.install"),
    okIcon: "add",
    act: () => install(box.checked),
  });
}

/**
 * Trusting plugin `p` as its folder is now.
 * @param {PluginInfo} p with a manifest
 * @param {() => Promise<void>} trust
 */
export function trustDialog(p, trust) {
  const m = /** @type {ManifestInfo} */ (p.manifest);
  actDialog({
    title: t("trust.title", { id: p.id }),
    body: [
      trustWarning(p.id, m),
      p.waiting.length ? h("p", {}, tn("trust.waiting", p.waiting.length)) : null,
    ],
    ok: t("action.trust"),
    okIcon: "check",
    act: trust,
  });
}

/**
 * Taking back the trust in plugin `p` as its folder is now.
 * @param {PluginInfo} p
 * @param {() => Promise<void>} untrust
 */
export function untrustDialog(p, untrust) {
  actDialog({
    title: t("untrust.title", { id: p.id }),
    body: [h("p", {}, inlineCode(t("untrust.text", { id: p.id }))), warn("info", t("untrust.everywhere"))],
    ok: t("action.untrust"),
    okIcon: "block",
    act: untrust,
  });
}

/**
 * Removing plugin `p`'s folder: which procedures become invalid, and which
 * lose their agent's calls.
 * @param {PluginInfo} p
 * @param {() => Promise<void>} remove
 */
export function removeDialog(p, remove) {
  const { invalid, calls } = removeEffects(p);
  /** @param {PluginUse[]} list */
  const names = (list) =>
    h(
      "ul",
      { class: "plain uses" },
      list.map((u) => h("li", {}, h("b", {}, u.title), " ", h("span", { class: "muted" }, `${u.path} · ${useLine(u)}`))),
    );
  actDialog({
    title: t("remove.title", { id: p.id }),
    body: [
      h("p", {}, inlineCode(t("remove.text", { path: p.path }))),
      invalid.length ? [warn("warning", t("remove.invalid")), names(invalid)] : null,
      calls.length ? [warn("info", t("remove.calls")), names(calls)] : null,
      !invalid.length && !calls.length ? h("p", { class: "muted" }, t("remove.unused")) : null,
      h("p", { class: "muted" }, t("remove.trust_stays")),
    ],
    ok: t("action.remove"),
    okIcon: "delete",
    danger: true,
    act: remove,
  });
}
