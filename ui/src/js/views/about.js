// @ts-check
// The About page (docs/spec/ui.md, About), opened from the settings menu:
// the versions, "Copy details" for a bug report, and links that open in the
// browser. It is drawn again when the connection changes, and the focused
// control keeps its focus.

import { aboutFacts, aboutText } from "../about.js";
import { brand, h, icon } from "../dom.js";
import { t } from "../i18n.js";

/**
 * @typedef {import("../about.js").AboutInfo & {
 *   copy: (text: string) => void,
 *   open: (link: AppLink) => void,
 * }} AboutPageData
 */

/** @type {[AppLink, string, string][]} each link, its icon and its text */
const LINKS = [
  ["docs", "menu_book", "about.docs"],
  ["source", "code", "about.source"],
  ["issues", "feedback", "about.feedback"],
  ["license", "description", "about.license"],
];

/**
 * Draws the About page into `root`.
 * @param {HTMLElement} root
 * @param {AboutPageData} d
 */
export function paintAbout(root, d) {
  const focused =
    document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key
      : undefined;
  root.replaceChildren(
    h(
      "div",
      { class: "detail-inner about" },
      h(
        "header",
        {},
        h("div", { class: "crumb" }, icon("settings"), h("span", {}, t("settings.heading"))),
        h("h1", {}, t("about.title")),
      ),
      h(
        "div",
        { class: "about-card" },
        brand(),
        h("p", { class: "muted" }, t("about.text")),
        h("dl", { class: "kv" }, aboutFacts(d).map(([what, value]) => [h("dt", {}, what), h("dd", {}, value)])),
        h(
          "button",
          { class: "btn tonal", dataset: { key: "copy" }, disabled: d.system === null, onclick: () => d.copy(aboutText(d)) },
          icon("content_copy"),
          t("about.copy"),
        ),
      ),
      h(
        "ul",
        { class: "about-links" },
        LINKS.map(([link, glyph, text]) =>
          h(
            "li",
            {},
            h(
              "button",
              { class: "row-btn", dataset: { key: link }, title: t("about.opens_browser"), onclick: () => d.open(link) },
              icon(glyph),
              h("span", { class: "txt" }, t(text)),
              icon("open_in_new"),
            ),
          ),
        ),
      ),
    ),
  );
  if (focused) {
    const again = root.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (again instanceof HTMLElement) again.focus({ preventScroll: true });
  }
}
