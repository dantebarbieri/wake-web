"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { slotAt, moveItem } = require("./reorder.js");

// Two columns of 170x260 tiles with a 12px gap, like the iPhone layout.
const W = 170;
const H = 260;
const GAP = 12;
const slots = [0, 1, 2, 3].map((i) => {
  const left = (i % 2) * (W + GAP);
  const top = Math.floor(i / 2) * (H + GAP);
  return { left, top, right: left + W, bottom: top + H };
});

test("dragging across a neighbour swaps once, even with a jittery finger", () => {
  // Jiji (slot 3) dragged left over Calcifer (slot 2), with the finger wobbling ±6px
  // the whole way, including right at the boundary that used to flip back and forth.
  let at = 3;
  let swaps = 0;
  const y = slots[2].top + H / 2;
  for (let x = slots[3].right - 20; x >= slots[2].left + 20; x -= 1) {
    for (const wobble of [-6, 6, -3, 3, 0]) {
      const next = slotAt(slots, x + wobble, y, at);
      if (next !== at) swaps++;
      at = next;
    }
  }
  assert.equal(at, 2);
  assert.equal(swaps, 1);
});

test("hovering at a tile's edge doesn't claim it", () => {
  const edge = slots[2].right - 5;
  assert.equal(slotAt(slots, edge, slots[2].top + H / 2, 3), 3);
  assert.equal(slotAt(slots, slots[2].left + W / 2, slots[2].top + H / 2, 3), 2);
});

test("the gap between tiles and the area outside the grid keep the current slot", () => {
  assert.equal(slotAt(slots, W + GAP / 2, H / 2, 1), 1);
  assert.equal(slotAt(slots, -50, -50, 2), 2);
});

test("moveItem moves one entry and keeps the rest in order", () => {
  assert.deepEqual(moveItem([0, 1, 2, 3], 3, 2), [0, 1, 3, 2]);
  assert.deepEqual(moveItem([0, 1, 2, 3], 0, 3), [1, 2, 3, 0]);
  assert.deepEqual(moveItem([0, 1, 2, 3], 2, 2), [0, 1, 2, 3]);
});
