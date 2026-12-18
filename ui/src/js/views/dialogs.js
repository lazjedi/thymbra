// @ts-check
// The app's dialogs over the window (docs/spec/ui.md): "Run now" with the
// procedure's inputs, the question before cancelling a run, "New procedure"
// and the note at the first close to the tray. They use the page's one
// `<dialog id="dialog">`; Escape closes it as Cancel.

import { $, h, icon, inlineCode } from "../dom.js";
import { t } from "../i18n.js";
import { messageOf } from "../connection.js";
import { idProblem, suggestId } from "../ids.js";
import { body, initial, problem } from "../inputs.js";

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
