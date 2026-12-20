// @ts-check
// The menus that open under a button: the workspace menu, the settings menu
// and the Runs page's filters. One is open at a time, as `#menu`.

/**
 * Shows the menu `list` under `anchor`, until a click outside it, Escape or
 * one of its items closes it.
 * @param {HTMLElement} anchor
 * @param {HTMLElement} list
 */
export function popup(anchor, list) {
  const r = anchor.getBoundingClientRect();
  list.style.top = `${r.bottom + 4}px`;
  document.body.append(list);
  // Under the button, moved left as far as the window's edge asks.
  list.style.left = `${Math.max(8, Math.min(r.left, window.innerWidth - list.offsetWidth - 8))}px`;
  anchor.setAttribute("aria-expanded", "true");
  const first = list.querySelector("button:not(:disabled)");
  if (first instanceof HTMLElement) first.focus();
  setTimeout(() => document.addEventListener("click", outside, true));
  /** @param {MouseEvent} e */
  function outside(e) {
    const target = e.target instanceof Node ? e.target : null;
    // An item closes the menu itself, or keeps it open.
    if (target && list.isConnected && list.contains(target)) return;
    document.removeEventListener("click", outside, true);
    // A click on the button closes it through the button's own handler, also
    // when the page drew the button again meanwhile (the same `data-key`).
    if (target && anchor.contains(target)) return;
    const key = anchor.dataset.key;
    if (key && target instanceof Element && target.closest(`[data-key="${CSS.escape(key)}"]`)) return;
    closeMenu();
  }
}

/** Closes the open menu; says whether one was open. */
export function closeMenu() {
  const menu = document.getElementById("menu");
  if (!menu) return false;
  menu.remove();
  for (const b of document.querySelectorAll('[aria-haspopup="menu"][aria-expanded="true"]')) {
    b.setAttribute("aria-expanded", "false");
  }
  return true;
}
