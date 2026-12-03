/**
 * Geometry for drag-to-reorder, kept free of the DOM so it can be tested with `node --test`.
 *
 * Slots are the tile rectangles captured when a drag starts. They stay fixed for the whole
 * drag: other tiles only slide around with transforms, so a swap never moves the target out
 * from under the finger and makes it swap straight back.
 */
(function (root) {
  "use strict";

  /** The pointer must be this fraction of a slot's size inside its edges to claim it. */
  const INSET = 0.2;

  /**
   * The slot the dragged tile should occupy. Only the middle of another slot counts, and the
   * band between them keeps the current slot, so jitter at a boundary can't flip back and forth.
   * @param {{left: number, top: number, right: number, bottom: number}[]} slots
   * @param {number} x @param {number} y
   * @param {number} current
   * @returns {number}
   */
  function slotAt(slots, x, y, current) {
    for (let i = 0; i < slots.length; i++) {
      if (i === current) continue;
      const s = slots[i];
      const dx = (s.right - s.left) * INSET;
      const dy = (s.bottom - s.top) * INSET;
      if (x >= s.left + dx && x <= s.right - dx && y >= s.top + dy && y <= s.bottom - dy) return i;
    }
    return current;
  }

  /**
   * @template T
   * @param {T[]} order @param {number} from @param {number} to
   * @returns {T[]}
   */
  function moveItem(order, from, to) {
    const next = order.slice();
    const [item] = next.splice(from, 1);
    next.splice(to, 0, item);
    return next;
  }

  const api = { INSET, slotAt, moveItem };
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.Reorder = api;
})(this);
