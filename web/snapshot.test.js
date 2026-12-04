"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { encode, restore, ago } = require("./snapshot.js");

const machines = [
  { id: "calcifer", awake: true, awake_secs: 3600, uptime_secs: 86400, pending: null },
  { id: "jiji", awake: false, awake_secs: null, uptime_secs: null, pending: "wake" },
  { id: "totoro", awake: null, uptime_secs: null, pending: null },
];

test("restores the saved state with times moved on", () => {
  const text = encode(machines, { instance: "no-face", via: "fallback" }, 1_000_000);
  const restored = restore(text, 1_000_000 + 5 * 60_000 + 999);
  assert.equal(restored?.at, 1_000_000);
  assert.equal(restored?.instance, "no-face");
  assert.equal(restored?.via, "fallback");
  const [calcifer, jiji, totoro] = restored?.machines ?? [];
  assert.equal(calcifer.awake, true);
  assert.equal(calcifer.awake_secs, 3600 + 300);
  assert.equal(calcifer.uptime_secs, 86400 + 300);
  assert.equal(jiji.awake, false);
  assert.equal(jiji.awake_secs, null);
  assert.equal(jiji.pending, null, "nothing is pending after a restart");
  assert.equal(totoro.awake, null);
});

test("a clock that went backwards doesn't shrink the times", () => {
  const restored = restore(encode(machines, { instance: "calcifer", via: "primary" }, 2_000_000), 1_000_000);
  assert.equal(restored?.machines[0].awake_secs, 3600);
});

test("ignores missing, corrupt and old-format data", () => {
  assert.equal(restore(null, 0), null);
  assert.equal(restore("{not json", 0), null);
  assert.equal(restore(JSON.stringify(machines), 0), null);
  assert.equal(restore(JSON.stringify({ machines }), 0), null);
});

test("says how old it is", () => {
  assert.equal(ago(30_000), "just now");
  assert.equal(ago(5 * 60_000), "5m ago");
  assert.equal(ago(3 * 3_600_000 + 59 * 60_000), "3h ago");
  assert.equal(ago(2 * 86_400_000), "2d ago");
});
