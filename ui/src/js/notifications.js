// @ts-check
// The notifications page's data logic, without the DOM (docs/spec/ui.md,
// Notifications): the run changes that can give one, in their order.

/** @type {NotifyEvent[]} the order the page and `notify_on` list them in */
export const EVENTS = ["waiting", "failed", "succeeded", "cancelled"];

/**
 * `list` with `event` turned on or off, in the order of `EVENTS`, each
 * once: what `thymbra notifications events` gets.
 * @param {NotifyEvent[]} list
 * @param {NotifyEvent} event
 * @param {boolean} on
 * @returns {NotifyEvent[]}
 */
export function withEvent(list, event, on) {
  const set = new Set(list);
  if (on) set.add(event);
  else set.delete(event);
  return EVENTS.filter((e) => set.has(e));
}
