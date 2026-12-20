// @ts-check
// The app's dialogs over the window (docs/spec/ui.md): "Run now" with the
// procedure's inputs, the question before cancelling a run, "New procedure",
// the note at the first close to the tray, the plugins page's install,
// trust, untrust and remove, a secret's value and its removal, and the Daemon
// page's restart, "Start at login" off and "Clear log", and the Approvals
// page's revoke and forget. They use the page's one
// `<dialog id="dialog">`; Escape closes it as Cancel.

import { $, h, icon, inlineCode } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";
import { messageOf } from "../connection.js";
import { idProblem, suggestId } from "../ids.js";
import { body, initial, problem } from "../inputs.js";
import { notPassed, removeEffects } from "../plugins.js";
import { nameProblem, stepUses } from "../secrets.js";
import { nameOf } from "../daemon.js";
import { describe } from "../schedule.js";
import { manifestRows, useLine } from "./plugins.js";
import { useText } from "./secrets.js";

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

/**
 * A secret's value (docs/spec/ui.md, Secrets): one hidden line, with a
 * button that shows it while typing; the value it has now is never shown.
 * Without `name` it asks for one too ("Add secret…"). `save` stores it and
 * resolves where the value went; a value in a file says so before the
 * dialog closes.
 * @param {object} o
 * @param {string | null} o.name the secret's, or `null` for a new one
 * @param {boolean} o.replace it has a value now
 * @param {Set<string>} o.taken names that are set, which a new one cannot have
 * @param {(name: string, value: string) => Promise<"keychain" | "file" | null>} o.save
 */
export function secretDialog(o) {
  const dialog = dialogEl();
  const error = h("p", { class: "dialog-error", role: "alert", hidden: true });
  const cancel = h("button", { class: "btn text", type: "button", onclick: () => dialog.close() }, t("action.cancel"));
  const ok = h("button", { class: "btn filled", type: "submit" }, icon("key"), t("action.save"));
  const nameField = o.name
    ? null
    : /** @type {HTMLInputElement} */ (
        h("input", { type: "text", id: "secret-name", class: "text-field mono", autocomplete: "off", spellcheck: "false" })
      );
  const nameNote = h("span", { class: "field-note muted" }, inlineCode(t("secret.name_rule")));
  const value = /** @type {HTMLInputElement} */ (
    h("input", {
      type: "password",
      id: "secret-value",
      class: "text-field mono",
      autocomplete: "off",
      spellcheck: "false",
      "aria-describedby": "secret-value-note",
    })
  );
  const eye = h(
    "button",
    {
      class: "icon-btn eye",
      type: "button",
      "aria-label": t("secret.show"),
      title: t("secret.show"),
      "aria-pressed": "false",
      onclick: () => {
        const shown = value.type === "password";
        value.type = shown ? "text" : "password";
        eye.setAttribute("aria-pressed", String(shown));
        eye.replaceChildren(icon(shown ? "visibility_off" : "visibility"));
        value.focus();
      },
    },
    icon("visibility"),
  );
  const name = () => o.name ?? nameField?.value ?? "";

  const check = () => {
    const p = nameField ? nameProblem(nameField.value, o.taken) : null;
    if (nameField) {
      const bad = p === "invalid" || p === "taken";
      nameNote.classList.toggle("field-error", bad);
      nameNote.classList.toggle("muted", !bad);
      nameNote.replaceChildren(...inlineCode(bad ? t(`secret.name_${p}`) : t("secret.name_rule")));
    }
    const fine = p === null && value.value !== "";
    ok.disabled = !fine;
    return fine;
  };
  nameField?.addEventListener("input", check);
  value.addEventListener("input", check);

  /** After a value went to a file, not the keychain: said once, then OK. */
  const inFile = () => {
    const done = h("button", { class: "btn filled", type: "button", onclick: () => dialog.close() }, t("action.ok"));
    dialog.replaceChildren(
      h("h2", {}, ...inlineCode(t("secret.saved_title", { name: name() }))),
      h("p", { class: "hint" }, icon("warning"), h("span", {}, inlineCode(t("secret.in_file")))),
      h("div", { class: "actions" }, done),
    );
    done.focus();
  };

  const form = h(
    "form",
    {
      method: "dialog",
      onsubmit: async (/** @type {SubmitEvent} */ e) => {
        e.preventDefault();
        if (!check()) return;
        const fields = [ok, cancel, value, eye, ...(nameField ? [nameField] : [])];
        for (const f of fields) f.disabled = true;
        error.hidden = true;
        try {
          const place = await o.save(name(), value.value);
          value.value = "";
          if (place === "file") inFile();
          else dialog.close();
        } catch (err) {
          error.replaceChildren(icon("error"), h("span", {}, messageOf(err)));
          error.hidden = false;
          for (const f of fields) f.disabled = false;
          check();
        }
      },
    },
    h(
      "h2",
      {},
      ...inlineCode(o.name ? t(o.replace ? "secret.replace_title" : "secret.set_title", { name: o.name }) : t("secret.add_title")),
    ),
    h("p", {}, inlineCode(t(o.replace ? "secret.replace_text" : "secret.text"))),
    h(
      "div",
      { class: "fields" },
      nameField ? h("div", { class: "field" }, h("label", { for: "secret-name" }, t("secret.name")), nameField, nameNote) : null,
      h(
        "div",
        { class: "field" },
        h("label", { for: "secret-value" }, t("secret.value")),
        h("div", { class: "secret-input" }, value, eye),
        h("span", { class: "field-note muted", id: "secret-value-note" }, inlineCode(t("secret.one_line"))),
      ),
    ),
    error,
    h("div", { class: "actions" }, cancel, ok),
  );
  // Nothing of the value stays in the page once the dialog is closed.
  dialog.addEventListener("close", () => (value.value = ""), { once: true });
  dialog.replaceChildren(form);
  check();
  dialog.showModal();
  (nameField ?? value).focus();
}

/**
 * Removing secret `s`: who uses it here, and that other workspaces may too.
 * @param {SecretEntry} s
 * @param {() => Promise<void>} remove
 */
export function removeSecretDialog(s, remove) {
  const fail = stepUses(s.used_by);
  const others = s.used_by.filter((u) => !fail.includes(u));
  /** @param {SecretUse[]} list */
  const names = (list) => h("ul", { class: "plain uses" }, list.map((u) => h("li", {}, useText(u))));
  actDialog({
    title: t("secret.remove_title", { name: s.name }),
    body: [
      h("p", {}, inlineCode(t(s.place === "file" ? "secret.remove_text_file" : "secret.remove_text"))),
      fail.length ? [warn("warning", t("secret.remove_fails")), names(fail)] : null,
      others.length ? [warn("info", t("secret.remove_others")), names(others)] : null,
      !s.used_by.length ? h("p", { class: "muted" }, t("secret.remove_unused")) : null,
      h("p", { class: "muted" }, t("secret.remove_everywhere")),
    ],
    ok: t("action.remove"),
    okIcon: "delete",
    danger: true,
    act: remove,
  });
}

/**
 * "Restart daemon": `daemon stop`, then the app starts it again. Running
 * steps are interrupted (ADR-002, ADR-012).
 * @param {number} openRuns runs that have not ended
 * @param {() => Promise<void>} restart
 */
export function restartDialog(openRuns, restart) {
  actDialog({
    title: t("daemon_page.restart_title"),
    body: [
      h("p", {}, t("daemon_page.restart_text")),
      openRuns
        ? warn("warning", tn("daemon_page.restart_runs", openRuns))
        : h("p", { class: "muted" }, t("daemon_page.restart_no_runs")),
    ],
    ok: t("action.restart"),
    okIcon: "restart_alt",
    danger: openRuns > 0,
    act: restart,
  });
}

/**
 * "Clear log": the daemon log and its older file are emptied; the daemon
 * goes on writing.
 * @param {() => Promise<void>} clear
 */
export function clearLogDialog(clear) {
  actDialog({
    title: t("daemon_log.clear_title"),
    body: [h("p", {}, t("daemon_log.clear_text"))],
    ok: t("action.clear_log"),
    okIcon: "delete",
    danger: true,
    act: clear,
  });
}

/**
 * Turning "Start at login" off while the workspace has scheduled procedures:
 * they run only while the daemon runs.
 * @param {ProcedureInfo[]} procedures `scheduled` ones, by name
 * @param {() => Promise<void>} turnOff
 */
export function loginOffDialog(procedures, turnOff) {
  actDialog({
    title: t("daemon_page.off_title"),
    body: [
      h("p", {}, t("daemon_page.off_text")),
      h(
        "ul",
        { class: "plain uses" },
        procedures.map((p) => h("li", {}, h("b", {}, nameOf(p)), p.schedule ? ` · ${describe(p.schedule) ?? p.schedule}` : null)),
      ),
      h("p", { class: "muted" }, t("daemon_page.off_note")),
    ],
    ok: t("action.turn_off"),
    okIcon: "block",
    act: turnOff,
  });
}

/**
 * Taking back procedure `a`'s approval (ADR-004): its next runs wait for a
 * new one, and its open runs are cancelled.
 * @param {ProcedureApproval} a
 * @param {RunSummary[]} open its open runs
 * @param {boolean} plans whether it has stored plans, which stay
 * @param {() => Promise<void>} revoke
 */
export function revokeDialog(a, open, plans, revoke) {
  const name = a.title ?? a.procedure;
  actDialog({
    title: t("approvals.revoke_title", { name }),
    body: [
      h("p", {}, t(a.state === "approved" || a.state === "invalid" ? "approvals.revoke_text" : "approvals.forget_text")),
      open.length
        ? [
            warn("warning", tn("approvals.revoke_runs", open.length)),
            h(
              "ul",
              { class: "plain uses" },
              open.map((r) =>
                h("li", {}, h("b", {}, formatTime(r.created ?? r.scheduled_for)), ` · ${t(`run.status.${r.status ?? "unreadable"}`)}`),
              ),
            ),
          ]
        : null,
      plans ? h("p", { class: "muted" }, t("approvals.revoke_plans")) : null,
    ],
    ok: t(a.state === "approved" || a.state === "invalid" ? "action.revoke" : "action.forget"),
    okIcon: "block",
    danger: true,
    act: revoke,
  });
}

/**
 * Forgetting a stored plan that is in use: the step's next plan asks a
 * person again. No run changes.
 * @param {StoredPlan} p
 * @param {() => Promise<void>} forget
 */
export function forgetPlanDialog(p, forget) {
  actDialog({
    title: t("approvals.forget_plan_title", { step: p.step_title ?? p.step }),
    body: [h("p", {}, t("approvals.forget_plan_text", { name: p.title ?? p.procedure }))],
    ok: t("action.forget"),
    okIcon: "delete",
    danger: true,
    act: forget,
  });
}
