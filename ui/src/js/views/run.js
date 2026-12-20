// @ts-check
// The run view (docs/spec/ui.md, Window): the header, then the steps in a
// vertical list joined by a line, each with a panel for what it waits for,
// its plan, its calls and its output. It draws a `RunInfo` as the daemon
// gives it; the shell reads the run again after its events and calls
// `update`, which changes only what changed, so open panels and the
// output's scroll position stay. A waiting step has the buttons of its wait
// (docs/spec/ui.md, What a waiting step offers); the header has "Cancel run".

import { $, cookie, h, icon, inlineCode } from "../dom.js";
import { formatTime, t, tn } from "../i18n.js";
import { answersFor, clock, duration, isOpen, overall, stepLook, waitKey } from "../runs.js";
import { pluginOf } from "../plugins.js";
import { confirmDialog } from "./dialogs.js";

/** @typedef {import("../output.js").LiveLog} LiveLog */
/** @typedef {import("../http.js").StepAnswer} StepAnswer */
/** @typedef {{ ratio: number | null, message: string | null }} Progress */

/**
 * What the view needs from the shell.
 * @typedef {object} RunViewHost
 * @property {(s: StepInfo) => LiveLog | null} log the output of the step's latest attempt, if it has an output file
 * @property {(step: string) => Progress | undefined} progress the step's last reported progress
 * @property {(step: string) => boolean | undefined} toggled whether the user opened (`true`) or closed (`false`) the step
 * @property {(step: string, open: boolean) => void} toggle the user opened or closed the step
 * @property {(() => void) | null} openEditor opens the procedure file; `null` when it is not known
 * @property {() => void} openProcedure shows the run's procedure, for its approval
 * @property {(plugin: string) => void} reviewPlugin shows the plugins page at this plugin's card
 * @property {(names: string[]) => string[]} unsetSecrets those of `names` that have no value
 * @property {(name: string) => void} setSecret asks for a secret's value
 * @property {(step: string, answer: StepAnswer) => Promise<void>} answer answers a waiting
 *   step; rejects when the daemon refused, after saying why
 * @property {() => Promise<void>} cancel cancels the run; rejects as `answer` does
 * @property {(() => void) | null} back "← Runs" when the run was opened from the Runs page
 */

/** Material Symbols for executors; an external plugin gets `extension`. */
/** @type {Record<string, string>} */
const EXEC_ICON = {
  human: "person",
  agent: "smart_toy",
  "plugin:shell": "terminal",
  "plugin:http": "language",
  "plugin:notify": "notifications",
  "plugin:git": "commit",
};

/** @param {string} executor */
export const execIcon = (executor) => EXEC_ICON[executor] ?? "extension";
/** `plugin:shell` → `shell`. @param {string} executor */
export const execName = (executor) => executor.replace(/^plugin:/, "");

/** The icon of a state, in a badge, a chip or a list. @param {string} look @param {string} [wait] */
export function stateIcon(look, wait = "") {
  switch (look) {
    case "running":
      return cookie();
    case "waiting":
      return icon(wait === "needs_input" ? "front_hand" : wait === "needs_agent" ? "hourglass_top" : wait === "interrupted" ? "warning" : "pending", "fill");
    case "succeeded":
      return icon("check");
    case "failed":
      return icon("close");
    case "skipped":
      return icon("skip_next");
    case "cancelled":
    case "notrun":
      return icon("block");
    default:
      return null;
  }
}

/** Steps whose panel is open unless the user closed it. */
const OPEN_LOOKS = new Set(["running", "waiting", "failed"]);
/** Steps the line has passed. */
const DONE_LOOKS = new Set(["succeeded", "failed", "skipped"]);

/**
 * @typedef {object} StepEls
 * @property {HTMLLIElement} li
 * @property {HTMLElement} badge
 * @property {HTMLButtonElement} head
 * @property {HTMLElement} meta
 * @property {HTMLElement} time
 * @property {HTMLElement} panel
 * @property {HTMLElement} top
 * @property {HTMLElement} prog
 * @property {HTMLElement} calls
 * @property {HTMLElement} logWrap
 * @property {HTMLElement} logName
 * @property {HTMLElement} log
 * @property {HTMLElement} bottom
 * @property {string} look the drawn state, with its wait
 * @property {string} sig what the panel's text was drawn from
 * @property {number} gen the drawn output's `LiveLog.gen`
 * @property {number} total the drawn output's `LiveLog.total`
 * @property {LiveLog | null} drawnLog
 */

export class RunView {
  /**
   * @param {HTMLElement} root
   * @param {RunViewHost} host
   */
  constructor(root, host) {
    this.root = root;
    this.host = host;
    /** @type {RunInfo | null} */
    this.run = null;
    /** @type {Map<string, StepEls>} */
    this.els = new Map();
    /** @type {HTMLElement | null} */
    this.header = null;
    /**
     * A step the view was opened at: it stays in view while outputs read
     * later make the steps above it taller, until the user scrolls or
     * clicks, or for a few seconds.
     * @type {string | null}
     */
    this.pin = null;
    this.pinTimer = 0;
    /** @type {Set<string>} steps whose answer is on its way */
    this.busy = new Set();
    /** "Cancel run" is on its way. */
    this.cancelling = false;
  }

  /**
   * Draws `run` anew, for a run just opened.
   * @param {RunInfo} run
   * @param {string | null} [focus] a step to open and scroll to
   */
  show(run, focus = null) {
    this.run = run;
    this.els = new Map();
    this.header = h("header", {});
    const steps = h("ol", { class: "steps" });
    for (const s of run.steps) {
      const els = stepFrame(s, () => this.toggle(s.id));
      this.els.set(s.id, els);
      steps.append(els.li);
    }
    const inner = h("div", { class: "detail-inner" }, this.header, steps);
    for (const ev of ["wheel", "pointerdown", "keydown", "touchstart"]) {
      inner.addEventListener(ev, () => (this.pin = null), { passive: true });
    }
    this.root.replaceChildren(inner);
    this.update(run);
    if (focus) this.focus(focus);
  }

  /**
   * Draws what changed: `run` is the same run, read again.
   * @param {RunInfo} run
   */
  update(run) {
    const same =
      run.steps.length === this.els.size && run.steps.every((s) => this.els.has(s.id));
    if (!same) return this.show(run);
    this.run = run;
    this.paintHeader();
    for (const s of run.steps) this.paintStep(s);
    this.keepPinned();
  }

  /** Opens step `id` and scrolls to it. @param {string} id */
  focus(id) {
    const els = this.els.get(id);
    if (!els) return;
    if (!els.li.classList.contains("open")) this.toggle(id);
    els.head.focus({ preventScroll: true });
    this.pin = id;
    clearTimeout(this.pinTimer);
    this.pinTimer = window.setTimeout(() => (this.pin = null), 3000);
    this.keepPinned();
  }

  keepPinned() {
    const els = this.pin ? this.els.get(this.pin) : undefined;
    els?.li.scrollIntoView({ block: "nearest" });
  }

  /** @param {string} id */
  toggle(id) {
    const els = this.els.get(id);
    if (!els) return;
    this.host.toggle(id, !els.li.classList.contains("open"));
    const s = this.run?.steps.find((x) => x.id === id);
    if (s) this.paintStep(s);
  }

  /** The step's output or progress changed. @param {string} id */
  paintLive(id) {
    const s = this.run?.steps.find((x) => x.id === id);
    if (s) this.paintStep(s);
    this.keepPinned();
  }

  /** Every second while the run is open: the running times. */
  tick() {
    if (!this.run) return;
    const el = this.header?.querySelector('[data-k="elapsed"]');
    if (el) el.textContent = elapsed(this.run);
    const open = isOpen(this.run);
    for (const s of this.run.steps) {
      const els = this.els.get(s.id);
      if (els) els.time.textContent = stepTime(s, open);
    }
  }

  /**
   * The buttons of a waiting step, by what it waits for; `null` for an
   * agent's wait, which no person answers.
   * @param {StepInfo} s
   * @param {string} wait
   */
  buttons(s, wait) {
    const list = answersFor(wait, s.definition.choice ?? []);
    if (!list.length) return null;
    const row = h("div", { class: "btn-row" });
    // A plugin that is not trusted: its card says what trusting it means.
    const plugin = wait === "plugin" ? pluginOf(s.executor) : null;
    if (plugin) {
      row.append(
        h("button", { class: "btn tonal", onclick: () => this.host.reviewPlugin(plugin) }, icon("extension"), t("action.review_plugin")),
      );
    }
    for (const { label, answer, style, sym } of list) {
      row.append(
        h(
          "button",
          {
            class: `btn ${style}`,
            disabled: this.busy.has(s.id),
            onclick: () => (answer === "procedure" ? this.host.openProcedure() : this.act(s.id, answer, row)),
          },
          sym ? icon(sym) : null,
          label,
        ),
      );
    }
    return row;
  }

  /**
   * "Set `name`…" for each secret the failed step read without a value.
   * @param {string[]} names
   */
  secretButtons(names) {
    return h(
      "div",
      { class: "btn-row" },
      names.map((n) =>
        h("button", { class: "btn tonal", onclick: () => this.host.setSecret(n) }, icon("key"), h("span", {}, inlineCode(t("action.set_named_secret", { name: n })))),
      ),
    );
  }

  /**
   * Sends a person's answer. The buttons stay off when it went through:
   * the run, read again, no longer waits there.
   * @param {string} step
   * @param {StepAnswer} answer
   * @param {HTMLElement} row
   */
  async act(step, answer, row) {
    if (answer.kind === "resolve" && answer.resolution === "cancel_run" && !(await askCancel())) return;
    this.busy.add(step);
    setButtons(row, true);
    try {
      await this.host.answer(step, answer);
    } catch {
      setButtons(row, false);
    } finally {
      this.busy.delete(step);
    }
  }

  async cancelRun() {
    if (this.cancelling || !(await askCancel())) return;
    this.cancelling = true;
    this.paintHeader();
    try {
      await this.host.cancel();
    } catch {
      // The host said why.
    } finally {
      this.cancelling = false;
      if (this.run) this.paintHeader();
    }
  }

  paintHeader() {
    const run = /** @type {RunInfo} */ (this.run);
    const header = /** @type {HTMLElement} */ (this.header);
    const status = run.status ?? "unreadable";
    const forYou = run.waiting.length > 0;
    const label =
      status === "waiting" ? t(forYou ? "run.waiting_you" : "run.waiting_agent") : t(`run.status.${status}`);
    const look = status === "waiting" ? "waiting" : status === "pending" ? "" : status;
    const chips = [
      h("span", { class: `chip st ${status}` }, stateIcon(look, forYou ? "" : "needs_agent"), label),
      h("span", { class: "chip" }, icon(TRIGGER_ICON[run.trigger] ?? "play_arrow"), t(`run.trigger.${run.trigger}`)),
      h("span", { class: "chip", title: t("run.scheduled_for") }, icon("event"), formatTime(run.scheduled_for)),
      run.started_at ? h("span", { class: "chip mono", "data-k": "elapsed" }, elapsed(run)) : null,
    ];
    const { done, total } = overall(run.steps);
    const ended = !isOpen(run);
    const bar = total
      ? h(
          "div",
          { class: "overall" },
          wavy(done / total, ended ? `flat ${status}` : "", t("run.progress", { done, total })),
          h("span", { class: "n" }, t("run.progress", { done, total })),
        )
      : null;
    const editor = this.host.openEditor;
    const open = isOpen(run);
    const cancel = open
      ? h(
          "button",
          { class: "btn outlined danger", disabled: this.cancelling, onclick: () => this.cancelRun() },
          icon("stop"),
          t("action.cancel_run"),
        )
      : null;
    const forProcedure = open && run.waiting.some((w) => w.step === null);
    const back = this.host.back;
    const parts = [
      back
        ? h("button", { class: "btn text small back", onclick: back }, icon("arrow_back"), t("action.back_to_runs"))
        : null,
      h("div", { class: "crumb" }, icon("history"), h("span", {}, t("run.crumb")), h("code", { title: run.run_id }, run.run_id)),
      h("h1", {}, run.title ?? run.procedure_id),
      h("div", { class: "chips" }, chips),
      run.end_reason && (status === "failed" || status === "cancelled")
        ? h("p", { class: "muted end-reason" }, inlineCode(run.end_reason))
        : null,
      bar,
      editor || cancel
        ? h(
            "div",
            { class: "actions" },
            editor
              ? h("button", { class: "btn tonal", onclick: editor }, icon("open_in_new"), t("action.open_in_editor"))
              : null,
            cancel,
          )
        : null,
      forProcedure
        ? h(
            "div",
            { class: "note-card wait" },
            icon("pending", "fill"),
            h(
              "div",
              {},
              h("b", {}, t("run.awaits_procedure")),
              h("p", {}, t("run.awaits_procedure.text")),
              h(
                "div",
                { class: "btn-row" },
                h("button", { class: "btn filled", onclick: () => this.host.openProcedure() }, t("action.review_procedure")),
              ),
            ),
          )
        : null,
      run.state_error
        ? h(
            "div",
            { class: "banner", role: "alert" },
            icon("error", "fill"),
            h("div", {}, h("b", {}, t("run.unreadable")), h("p", { class: "mono" }, run.state_error)),
          )
        : null,
      run.missed ? missedNote(run) : null,
      run.skipped_occurrences && !run.missed
        ? h("p", { class: "hint" }, icon("skip_next"), h("span", {}, inlineCode(tn("run.overlap_skipped", run.skipped_occurrences))))
        : null,
      run.warnings.length
        ? h(
            "ul",
            { class: "warns" },
            run.warnings.map((w) => h("li", { class: "hint" }, icon("warning"), h("span", {}, inlineCode(w)))),
          )
        : null,
    ];
    header.replaceChildren(.../** @type {Node[]} */ (parts.filter(Boolean)));
  }

  /** @param {StepInfo} s */
  paintStep(s) {
    const els = this.els.get(s.id);
    const run = this.run;
    if (!els || !run) return;
    const runOpen = isOpen(run);
    const look = stepLook(s, runOpen);
    const wait = waitKey(s.reason, s.what);
    const drawn = `${look}:${look === "waiting" ? wait : ""}`;
    if (els.look !== drawn) {
      els.li.dataset.state = look;
      els.badge.replaceChildren(stateIcon(look, wait) ?? "");
      els.look = drawn;
    }
    els.li.toggleAttribute("data-done", DONE_LOOKS.has(look));
    const live = this.host.log(s);
    els.meta.replaceChildren(...meta(s, look, wait, live));
    els.time.textContent = stepTime(s, runOpen);

    // A step that failed for a secret without a value (`missing_value`).
    const unset = look === "failed" && s.reason === "missing_value" ? this.host.unsetSecrets(s.definition.secrets ?? []) : [];
    const sig = JSON.stringify([look, s.reason, s.what, s.message, s.plan, s.plan_approved, s.extension, s.review, s.outputs, s.agent, unset]);
    if (els.sig !== sig) {
      const buttons = look === "waiting" ? this.buttons(s, wait) : unset.length ? this.secretButtons(unset) : null;
      els.top.replaceChildren(...top(s, look, wait), ...(buttons ? [buttons] : []));
      els.bottom.replaceChildren(...bottom(s, look, wait));
      els.sig = sig;
    }
    paintProgress(els, s, look, this.host.progress(s.id));
    paintCalls(els, s);
    paintLog(els, s, live);

    const open = this.host.toggled(s.id) ?? OPEN_LOOKS.has(look);
    els.li.classList.toggle("open", open);
    els.head.setAttribute("aria-expanded", String(open));
    els.panel.inert = !open;
  }
}

/** @param {ParentNode} row @param {boolean} off */
function setButtons(row, off) {
  for (const b of row.querySelectorAll("button")) b.disabled = off;
}

const TRIGGER_ICON = /** @type {Record<string, string>} */ ({
  schedule: "schedule",
  late: "schedule",
  manual: "play_arrow",
  api: "play_arrow",
  agent: "smart_toy",
});

/** The run's running time, or how long it took. @param {RunInfo} run */
function elapsed(run) {
  if (!run.started_at) return "";
  const start = Date.parse(run.started_at);
  if (run.ended_at) return duration(Date.parse(run.ended_at) - start);
  return clock(Date.now() - start);
}

/**
 * The time at the end of a step's row: how long it has run or waited, or
 * how long it took.
 * @param {StepInfo} s
 * @param {boolean} runOpen
 */
function stepTime(s, runOpen) {
  if (!s.since) return "";
  const active = s.state === "running" || s.state === "claimed" || s.state === "waiting";
  if (active && runOpen) {
    const from = s.state === "waiting" ? s.since : (s.started_at ?? s.since);
    return clock(Date.now() - Date.parse(from));
  }
  if ((s.state === "succeeded" || s.state === "failed") && s.started_at) {
    return duration(Date.parse(s.since) - Date.parse(s.started_at));
  }
  return "";
}

/**
 * A step's row without its contents: they are painted by `paintStep`.
 * @param {StepInfo} s
 * @param {() => void} onToggle
 * @returns {StepEls}
 */
function stepFrame(s, onToggle) {
  const panelId = `panel-${s.id}`;
  const badge = h("span", { class: "badge" });
  const meta = h("span", { class: "meta" });
  const time = h("span", { class: "time" });
  const head = h(
    "button",
    { class: "head", "aria-controls": panelId, "aria-expanded": "false", onclick: onToggle },
    h("span", { class: "h-main" }, h("span", { class: "title" }, s.title), meta),
    time,
    icon("expand_more", "chev"),
  );
  const top = h("div", { class: "s-top" });
  const prog = h("div", { class: "s-prog", hidden: true }, wavy(0, "ind", ""), h("div", { class: "prog-msg" }));
  const calls = h("ul", { class: "calls", hidden: true });
  const logName = h("code", {});
  const log = h("div", { class: "log", tabindex: "0", role: "log", "aria-label": t("step.output") });
  const logWrap = h("div", { class: "s-log", hidden: true }, h("div", { class: "log-h" }, icon("terminal"), h("span", {}, t("step.output")), logName), log);
  const bottom = h("div", { class: "s-bottom" });
  const panel = h(
    "div",
    { class: "panel", id: panelId, role: "region", "aria-label": s.title },
    h("div", {}, h("div", { class: "panel-in" }, top, prog, calls, logWrap, bottom)),
  );
  const li = h(
    "li",
    { class: "step" },
    h("div", { class: "rail" }, badge, h("span", { class: "line" }, h("i", {}))),
    h("div", { class: "body" }, head, panel),
  );
  return { li, badge, head, meta, time, panel, top, prog, calls, logWrap, logName, log, bottom, look: "", sig: "", gen: -1, total: 0, drawnLog: null };
}

/**
 * The wavy progress bar of M3 Expressive.
 * @param {number} p 0 to 1
 * @param {string} cls `ind` (no total known), `flat <status>` (the run ended) or ``
 * @param {string} label
 */
function wavy(p, cls, label) {
  const bar = h(
    "div",
    { class: `wavy ${cls}`.trim(), role: "progressbar", "aria-valuemin": "0", "aria-valuemax": "100", "aria-label": label || null },
    h("span", { class: "w-ind" }),
    h("span", { class: "w-track" }),
    h("span", { class: "w-stop" }),
  );
  setBar(bar, cls.includes("ind") ? null : p);
  return bar;
}

/** @param {HTMLElement} bar @param {number | null} p `null`: not known */
function setBar(bar, p) {
  bar.classList.toggle("ind", p === null);
  bar.classList.toggle("full", p !== null && p >= 1);
  bar.style.setProperty("--p", String(p ?? 0));
  if (p === null) bar.removeAttribute("aria-valuenow");
  else bar.setAttribute("aria-valuenow", String(Math.round(p * 100)));
}

/**
 * The row's second line: the executor, then a few words on the state.
 * @param {StepInfo} s
 * @param {string} look
 * @param {string} wait
 * @param {LiveLog | null} live
 */
function meta(s, look, wait, live) {
  /** @type {(Node | string)[]} */
  const out = [h("span", { class: "exec" }, icon(execIcon(s.executor)), execName(s.executor))];
  let text = "";
  let mono = false;
  switch (look) {
    case "running":
      if (s.state === "claimed") text = t("step.claimed", { agent: s.agent ?? t("step.an_agent") });
      else {
        text = live?.lines.at(-1) ?? "";
        mono = !!text;
        if (!text) text = t("step.running");
      }
      break;
    case "pending":
      if (s.state === "retry_scheduled" && s.retry_at) text = t("step.retry_at", { when: formatTime(s.retry_at) });
      break;
    case "waiting":
      text = t(`wait.${wait}`);
      break;
    case "succeeded": {
      const choice = s.executor === "human" ? s.outputs.choice : undefined;
      if (typeof choice === "string") text = t("step.chose", { choice });
      break;
    }
    case "failed":
      text = t("step.failed", { reason: s.reason ?? "" });
      break;
    case "skipped":
      text = t(`step.skipped.${s.reason ?? "condition"}`);
      break;
    case "notrun":
      text = t("step.notrun");
      break;
  }
  if (text) out.push(h("span", { class: `m-text ${mono ? "mono" : ""}`.trim() }, text));
  const d = s.definition;
  if ((look === "pending" || look === "skipped") && d.when && s.reason !== "rejected") {
    out.push(h("span", { class: "tag" }, "when ", h("code", {}, d.when)));
  }
  if (look === "pending" && d.approval !== "none") out.push(h("span", { class: "tag" }, `approval: ${d.approval}`));
  return out;
}

/**
 * The top of the panel: the task, and what the step waits for or why it
 * failed.
 * @param {StepInfo} s
 * @param {string} look
 * @param {string} wait
 * @returns {Node[]}
 */
function top(s, look, wait) {
  /** @type {(Node | null)[]} */
  const out = [];
  // What a person reads has the values in it.
  const desc = s.filled.description.trim();
  if (desc && (look === "running" || look === "waiting" || look === "pending")) {
    out.push(h("p", { class: "desc" }, inlineCode(desc)));
  }
  if (look === "waiting") {
    switch (wait) {
      case "needs_agent":
        out.push(hint("info", t("wait.needs_agent.hint")));
        break;
      case "plan":
        out.push(planCard(s.plan, t("plan.from", { agent: s.agent ?? t("step.an_agent") }), true));
        break;
      case "plan_extension":
        out.push(planCard(s.extension, t("plan.extension", { agent: s.agent ?? t("step.an_agent") }), true));
        break;
      case "before":
        out.push(willRun(s));
        break;
      case "after":
        out.push(reviewCard(s));
        break;
      case "plugin":
        out.push(hint("info", t("wait.plugin.hint", { plugin: pluginOf(s.executor) ?? execName(s.executor) })));
        break;
      case "interrupted":
        out.push(hint("warning", t("wait.interrupted.hint")));
        break;
    }
  }
  if (look === "failed") {
    out.push(
      h(
        "div",
        { class: "fail" },
        icon("error", "fill"),
        h("div", {}, h("b", {}, inlineCode(s.message ?? t("step.failed_plain"))), h("span", {}, "reason: ", h("code", {}, s.reason ?? ""))),
      ),
    );
  }
  return /** @type {Node[]} */ (out.filter(Boolean));
}

/**
 * The bottom of the panel: the approved plan and the outputs.
 * @param {StepInfo} s
 * @param {string} look
 * @param {string} wait
 * @returns {Node[]}
 */
function bottom(s, look, wait) {
  /** @type {Node[]} */
  const out = [];
  if (s.plan && s.plan_approved && !(look === "waiting" && wait === "plan")) {
    out.push(
      h(
        "details",
        { class: "more" },
        h("summary", {}, icon("expand_more"), t("plan.approved")),
        planCard(s.plan, t("plan.from", { agent: s.agent ?? t("step.an_agent") }), false),
      ),
    );
  }
  const outputs = Object.entries(s.outputs);
  if (look === "succeeded" && outputs.length) {
    out.push(h("div", {}, h("div", { class: "outs-h" }, t("step.outputs")), values(outputs)));
  }
  return out;
}

/** @param {string} sym @param {string | (Node | string)[]} text */
function hint(sym, text) {
  return h("p", { class: "hint" }, icon(sym), h("span", {}, typeof text === "string" ? inlineCode(text) : text));
}

/** Names and values, one per row. @param {[string, unknown][]} entries */
function values(entries) {
  return h(
    "dl",
    { class: "kv mono" },
    entries.map(([k, v]) => [h("dt", {}, k), h("dd", {}, typeof v === "string" ? v : JSON.stringify(v))]),
  );
}

/**
 * An agent's plan, or the calls and paths it asks to add
 * (`docs/spec/interfaces.md`, *Plan format*). A plan of another shape (a
 * log edited by hand) shows as JSON.
 * @param {unknown} plan
 * @param {string} heading
 * @param {boolean} notes say what approving does not cover
 */
export function planCard(plan, heading, notes) {
  const card = h("div", { class: "card" }, h("div", { class: "card-h" }, icon("smart_toy"), h("span", {}, heading)));
  const p = /** @type {{summary?: unknown, calls?: unknown, paths?: {read?: unknown, write?: unknown}} | null} */ (
    plan && typeof plan === "object" ? plan : null
  );
  if (!p || typeof p.summary !== "string") {
    card.append(h("pre", { class: "log" }, JSON.stringify(plan, null, 2)));
    return card;
  }
  /** @type {{plugin?: string, tool?: string, command?: string, hosts?: string[]}[]} */
  const calls = Array.isArray(p.calls) ? p.calls : [];
  /** @param {unknown} list */
  const paths = (list) =>
    Array.isArray(list) && list.length ? list.map((x) => [h("code", {}, String(x)), " "]) : t("plan.nothing");
  card.append(
    h("p", { class: "plan-sum" }, p.summary),
    h(
      "dl",
      { class: "kv" },
      calls.length
        ? [
            h("dt", {}, t("plan.calls")),
            h(
              "dd",
              {},
              calls.map((c, i) => [
                i ? h("br", {}) : null,
                h("span", { class: "exec" }, icon(execIcon(`plugin:${c.plugin}`)), `${c.plugin} · ${c.tool}`),
                c.command ? [" ", h("code", {}, c.command)] : null,
                c.hosts?.length ? [" ", h("code", {}, c.hosts.join(", "))] : null,
              ]),
            ),
          ]
        : null,
      h("dt", {}, t("plan.reads")),
      h("dd", {}, paths(p.paths?.read)),
      h("dt", {}, t("plan.writes")),
      h("dd", {}, paths(p.paths?.write)),
    ),
  );
  if (notes) {
    card.append(hint("info", t("plan.own_tools")));
    if (calls.some((c) => c.plugin === "shell")) card.append(hint("warning", t("plan.shell")));
  }
  return card;
}

/**
 * What a step waiting with `before` will run, with the values in it; under
 * a value that came from `${{ … }}`, faded, the text as written. Secrets
 * stay by name.
 * @param {StepInfo} s
 */
function willRun(s) {
  const d = s.filled;
  const w = s.definition;
  /** @type {[string, unknown, unknown][]} name, value, as written */
  const rows = [];
  if (d.run !== undefined) rows.push(["run", d.run, w.run]);
  if (d.shell) rows.push(["shell", "true", "true"]);
  if (d.tool !== undefined) rows.push(["tool", d.tool, w.tool]);
  for (const [k, v] of Object.entries(d.with)) rows.push([`with.${k}`, v, w.with[k]]);
  for (const [k, v] of Object.entries(d.env)) rows.push([`env.${k}`, v, w.env[k]]);
  /** @param {unknown} v */
  const text = (v) => (typeof v === "string" ? v : JSON.stringify(v));
  const list = h(
    "dl",
    { class: "kv mono" },
    rows.map(([k, v, written]) => [
      h("dt", {}, k),
      h("dd", {}, text(v)),
      written !== undefined && text(written) !== text(v)
        ? [h("dt", { class: "written" }), h("dd", { class: "written", title: t("wait.before.written") }, text(written))]
        : null,
    ]),
  );
  const card = h(
    "div",
    { class: "card" },
    h("div", { class: "card-h" }, icon(execIcon(s.executor)), h("span", {}, t("wait.before.title"))),
    list,
  );
  if (d.secrets.length) card.append(hint("key", t("wait.before.secrets", { names: d.secrets.join(", ") })));
  return card;
}

/** The result an `after` gate reviews. @param {StepInfo} s */
function reviewCard(s) {
  const r = s.review;
  const card = h("div", { class: "card" }, h("div", { class: "card-h" }, icon("pending"), h("span", {}, t("wait.after.title"))));
  const outputs = Object.entries(r?.outputs ?? {});
  card.append(outputs.length ? values(outputs) : h("p", { class: "muted" }, t("wait.after.no_outputs")));
  return card;
}

/** A note for a `missed` run (ADR-001). @param {RunInfo} run */
function missedNote(run) {
  const m = /** @type {MissedInfo} */ (run.missed);
  const vars = { first: formatTime(m.first), last: formatTime(m.last) };
  const skipped = run.status === "skipped";
  return h(
    "div",
    { class: "note-card" },
    icon("skip_next"),
    h(
      "div",
      {},
      h("b", {}, tn(skipped ? "run.missed_skipped" : "run.missed_late", m.count)),
      h("p", {}, inlineCode(t(skipped ? "run.missed_skipped.text" : "run.missed_late.text", vars))),
    ),
  );
}

/**
 * The progress bar under a busy step: filling when the step reports a
 * ratio, moving when it does not.
 * @param {StepEls} els
 * @param {StepInfo} s
 * @param {string} look
 * @param {Progress | undefined} p
 */
function paintProgress(els, s, look, p) {
  const busy = look === "running";
  els.prog.hidden = !busy;
  if (!busy) return;
  const known = s.state === "running" && p?.ratio != null ? Math.min(1, Math.max(0, p.ratio)) : null;
  setBar($(".wavy", els.prog), known);
  const by = s.agent ?? null;
  const msg =
    s.state === "claimed"
      ? t("step.claimed", { agent: s.agent ?? t("step.an_agent") })
      : p?.message
        ? by
          ? t("step.reported_by", { message: p.message, agent: by })
          : p.message
        : t("step.no_progress");
  $(".prog-msg", els.prog).textContent = msg;
}

/** The agent's `call_tool` calls, one row each (ADR-018). @param {StepEls} els @param {StepInfo} s */
function paintCalls(els, s) {
  els.calls.hidden = !s.calls.length;
  const drawn = els.calls.childElementCount;
  if (drawn > s.calls.length) els.calls.replaceChildren();
  for (const c of s.calls.slice(els.calls.childElementCount)) {
    const args = c.args === null || c.args === undefined ? "" : JSON.stringify(c.args);
    els.calls.append(
      h(
        "li",
        { class: `call ${c.status}`, title: c.message ?? null },
        icon(execIcon(`plugin:${c.plugin}`)),
        h("span", { class: "c-tool" }, `${c.plugin}.${c.tool}`),
        h("code", {}, args),
        h("span", { class: "c-res" }, t(`call.${c.status}`, { ms: c.duration_ms })),
      ),
    );
  }
}

/**
 * The output, live: the lines added since the last paint, or all of them
 * when they were replaced. The view follows the end unless the user
 * scrolled up.
 * @param {StepEls} els
 * @param {StepInfo} s
 * @param {LiveLog | null} live
 */
function paintLog(els, s, live) {
  els.logWrap.hidden = !live || live.lines.length === 0;
  if (!live) return;
  els.logName.textContent = `${s.id}.${s.attempt}.log`;
  const log = els.log;
  const atEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 24;
  if (els.drawnLog !== live || els.gen !== live.gen) {
    log.replaceChildren(...live.lines.map((l) => line(l, false)));
    els.drawnLog = live;
    els.gen = live.gen;
    els.total = live.total;
    log.scrollTop = log.scrollHeight;
    return;
  }
  const added = Math.min(live.total - els.total, live.lines.length);
  if (added <= 0) return;
  for (const l of live.lines.slice(-added)) log.append(line(l, true));
  while (log.childElementCount > live.lines.length) log.firstElementChild?.remove();
  els.total = live.total;
  if (atEnd) log.scrollTop = log.scrollHeight;
}

/** @param {string} text @param {boolean} fresh */
function line(text, fresh) {
  const cls = ["ln", text.startsWith("$ ") ? "cmd" : "", fresh ? "new" : ""].filter(Boolean).join(" ");
  return h("div", { class: cls }, text);
}

/** "Cancel run" cannot be undone: ask first. */
function askCancel() {
  return confirmDialog({
    title: t("cancel.title"),
    text: t("cancel.text"),
    ok: t("action.cancel_run"),
    cancel: t("cancel.keep"),
  });
}
