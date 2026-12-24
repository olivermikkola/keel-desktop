/**
 * Fields marked `data-keep` survive a redraw of the screen they are on, and so do open folds.
 * Without this, a download that finishes empties a form somebody is filling in.
 */
const FIELDS = "[data-keep][id]";
const isTick = (el) => el.type === "checkbox";

function isChanged(el) {
  if (isTick(el)) return el.checked !== el.defaultChecked;
  if (el.tagName === "SELECT") {
    const usual = [...el.options].findIndex((option) => option.defaultSelected);
    return el.selectedIndex !== Math.max(0, usual);
  }
  return el.value !== el.defaultValue;
}

/** Replaces the content of `host` and puts back what was typed there. */
export function redrawKeepingText(host, html) {
  const typed = [...host.querySelectorAll(FIELDS)].filter(isChanged)
    .map((el) => ({ id: el.id, value: el.value, checked: el.checked }));
  const open = [...host.querySelectorAll("details[id][open]")].map((el) => el.id);
  const active = host.ownerDocument.activeElement;
  const focus = active?.id && host.contains(active) && active.matches(FIELDS)
    ? { id: active.id, start: active.selectionStart, end: active.selectionEnd }
    : null;

  host.innerHTML = html;

  const find = (id) => host.querySelector(`[id="${id}"]`);
  for (const id of open) find(id)?.setAttribute("open", "");
  for (const { id, value, checked } of typed) {
    const el = find(id);
    if (!el) continue;
    if (isTick(el)) el.checked = checked;
    else el.value = value;
  }
  const field = focus && find(focus.id);
  if (field) {
    field.focus({ preventScroll: true });
    if (typeof focus.start === "number") field.setSelectionRange(focus.start, focus.end);
  }
}

/** Call when a form was saved, so that the next redraw shows the saved values. */
export function forgetTyped(host, ids) {
  for (const id of ids) {
    const el = host.querySelector(`[id="${id}"]`);
    if (!el) continue;
    if (isTick(el)) el.checked = el.defaultChecked;
    else if (el.tagName === "SELECT") el.selectedIndex = Math.max(0, [...el.options].findIndex((o) => o.defaultSelected));
    else el.value = el.defaultValue;
  }
}

/** True when a text field in `root` holds something other than what it was opened with. */
export function hasTypedText(root) {
  return [...root.querySelectorAll("input:not([type=checkbox]), textarea")].some((el) => el.value !== el.defaultValue);
}
