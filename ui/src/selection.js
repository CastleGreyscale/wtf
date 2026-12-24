// The selection: a set of slots (`picked`), the one the detail panel and the
// arrow keys work from (`focus`), and where a Shift range starts (`anchor`).
// Slots, not paths, for the reason in useListing; a refresh remaps them.

export const EMPTY = Object.freeze({ focus: null, anchor: null, picked: new Set() });

/** Just `slot` (or nothing, for null). */
export function single(slot) {
  return slot == null ? EMPTY : { focus: slot, anchor: slot, picked: new Set([slot]) };
}

/** Ctrl+click: add or remove `slot`, keeping the rest. */
export function toggle(sel, slot) {
  const picked = new Set(sel.picked);
  if (picked.has(slot)) picked.delete(slot);
  else picked.add(slot);
  return { focus: slot, anchor: slot, picked };
}

/**
 * Shift+click or Shift+arrow: everything between the anchor and `slot` in
 * view order (`slots`), replacing the selection, or added to it with `add`
 * (Ctrl+Shift). The anchor stays put so the range can be dragged out.
 */
export function range(sel, slot, slots, add = false) {
  const anchor = sel.anchor ?? slot;
  const a = slots.indexOf(anchor);
  const b = slots.indexOf(slot);
  if (a < 0 || b < 0) return single(slot);
  const picked = add ? new Set(sel.picked) : new Set();
  for (let i = Math.min(a, b); i <= Math.max(a, b); i++) picked.add(slots[i]);
  return { focus: slot, anchor, picked };
}

/** Everything in view. */
export function all(slots, sel) {
  if (!slots.length) return EMPTY;
  const focus = sel.focus != null && slots.includes(sel.focus) ? sel.focus : slots[0];
  return { focus, anchor: sel.anchor ?? focus, picked: new Set(slots) };
}

/** After a refresh: slots move to `remap(slot)` (null = gone). */
export function remapSel(sel, remap) {
  const picked = new Set();
  for (const s of sel.picked) {
    const n = remap(s);
    if (n != null) picked.add(n);
  }
  const focus = sel.focus == null ? null : remap(sel.focus);
  const anchor = sel.anchor == null ? null : remap(sel.anchor);
  return { focus: focus ?? anchor ?? picked.values().next().value ?? null, anchor: anchor ?? focus, picked };
}

/** Select these slots (what an operation produced), the first focused. */
export function these(slots) {
  if (!slots.length) return EMPTY;
  return { focus: slots[0], anchor: slots[0], picked: new Set(slots) };
}

/** The picked slots in view order, for operations and copy. */
export function inOrder(sel, slots) {
  return slots.filter((s) => sel.picked.has(s));
}
