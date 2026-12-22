// @ts-check
// The About page's data, without DOM (docs/spec/ui.md, About).

import { t } from "./i18n.js";

/**
 * @typedef {object} AboutInfo
 * @property {string} app the app's version
 * @property {string | null} daemon the daemon's version, `null` while the app is not connected
 * @property {string | null} system the operating system, `null` until the Rust side answers
 */

/** The page's facts: what, and its value. @param {AboutInfo} a @returns {[string, string][]} */
export function aboutFacts(a) {
  return [
    [t("about.app"), a.app],
    [t("about.daemon"), a.daemon ?? t("daemon.not_connected")],
    [t("about.system"), a.system ?? "…"],
  ];
}

/** What "Copy details" copies, for a bug report. @param {AboutInfo} a */
export function aboutText(a) {
  return aboutFacts(a)
    .map(([what, value]) => `${what}: ${value}`)
    .join("\n");
}
