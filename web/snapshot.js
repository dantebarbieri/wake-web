/**
 * The last machine list the app saw, kept so it can open straight to the last known state
 * while it checks again. Free of the DOM so it can be tested with `node --test`.
 */
(function (root) {
  "use strict";

  /**
   * @param {any[]} machines as the API returned them
   * @param {{instance: string, via: string | null}} source the server that answered
   * @param {number} now ms since the epoch
   */
  function encode(machines, source, now) {
    return JSON.stringify({ at: now, instance: source.instance, via: source.via, machines });
  }

  /**
   * The saved list as it probably is now: awake and uptime times move on by the time since it
   * was saved, and nothing is pending any more. Null when there's nothing usable.
   * @param {string | null} text
   * @param {number} now ms since the epoch
   */
  function restore(text, now) {
    /** @type {any} */
    let saved;
    try {
      saved = JSON.parse(text || "null");
    } catch {
      return null;
    }
    if (!saved || !Array.isArray(saved.machines) || typeof saved.at !== "number") return null;
    const elapsed = Math.max(0, Math.floor((now - saved.at) / 1000));
    /** @param {number | null | undefined} secs */
    const later = (secs) => (typeof secs === "number" ? secs + elapsed : secs);
    const machines = saved.machines.map((/** @type {any} */ m) => ({
      ...m,
      pending: null,
      ...(m.awake ? { awake_secs: later(m.awake_secs), uptime_secs: later(m.uptime_secs) } : {}),
    }));
    return { at: saved.at, instance: saved.instance || "", via: saved.via || null, machines };
  }

  /** @param {number} ms how long ago */
  function ago(ms) {
    const mins = Math.floor(ms / 60_000);
    if (mins < 1) return "just now";
    if (mins < 60) return `${mins}m ago`;
    const hours = Math.floor(mins / 60);
    if (hours < 24) return `${hours}h ago`;
    return `${Math.floor(hours / 24)}d ago`;
  }

  const api = { encode, restore, ago };
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.Snapshot = api;
})(this);
