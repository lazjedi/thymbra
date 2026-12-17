// @ts-check
// The theme: it follows the OS until the user picks one with the toggle,
// which cycles system → light → dark (docs/spec/ui.md, Look).

/** @type {Theme[]} */
const ORDER = ["system", "light", "dark"];

/** @param {Theme} theme @returns {Theme} */
export function nextTheme(theme) {
  return ORDER[(ORDER.indexOf(theme) + 1) % ORDER.length];
}

/** The icon the toggle shows for `theme`. @param {Theme} theme */
export function themeIcon(theme) {
  return theme === "dark" ? "dark_mode" : theme === "light" ? "light_mode" : "contrast";
}

/** tokens.css reads `data-theme`; without it the OS decides. @param {Theme} theme */
export function applyTheme(theme) {
  const root = document.documentElement;
  if (theme === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", theme);
}
