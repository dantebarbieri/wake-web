// @ts-check
/* global Reorder, Snapshot */
// Wake PWA: lists the machines known to wake and wakes or sleeps them through
// the wake-web API. Tries this server first and falls back to another
// wake-web instance (e.g. no-face over Tailscale) when this one is down.

const KEYS = {
  fallbackOverride: "wake.fallbackOverride",
  serverFallback: "wake.serverFallback",
  primaryDownUntil: "wake.primaryDownUntil",
  snapshot: "wake.snapshot",
  /** Before snapshots: just the machine list, without its state. */
  legacyMachines: "wake.machines",
  order: "wake.order",
};
const LIST_TIMEOUT_MS = 8000;
const ACTION_TIMEOUT_MS = 6000;
// After the primary fails, go straight to the fallback for a while.
const PRIMARY_DOWN_MS = 60_000;
const IDLE_REFRESH_MS = 20_000;
const BUSY_REFRESH_MS = 2_000;
// Touch and hold this long to pick a tile up for reordering.
const LONG_PRESS_MS = 450;
const PRESS_SLOP_PX = 10;

/** @typedef {{id: string, name: string, description: string, icon: string, can_wake: boolean,
 *   can_sleep: boolean, is_self: boolean, awake: boolean | null,
 *   awake_secs?: number | null, uptime_secs: number | null, woke_from?: "boot" | "resume" | null,
 *   pending: "wake" | "sleep" | null,
 *   last_result: {action: string, ok: boolean, message: string, at: number} | null,
 *   images?: {awake: string | null, asleep: string | null}}} Machine */

class Unreachable extends Error {}
class AuthRequired extends Error {}
class ApiError extends Error {
  /** @param {string} message @param {number} status */
  constructor(message, status) {
    super(message);
    this.status = status;
  }
}

const $ = (/** @type {string} */ id) => /** @type {HTMLElement} */ (document.getElementById(id));

const state = {
  /** @type {Machine[]} */
  machines: [],
  /** @type {"primary" | "fallback" | null} */
  via: null,
  instance: "",
  primaryInstance: "",
  version: "",
  /** When the machines shown were last fetched, while they're a remembered state; null when live. */
  /** @type {number | null} */
  staleAt: null,
  /** A tile is being dragged; renders wait until it's dropped. */
  dragging: false,
  /** Actions started from this device and not yet reflected by the server. */
  /** @type {Map<string, "wake" | "sleep">} */
  localPending: new Map(),
  /** @type {Set<string>} */
  seenResults: new Set(),
  loaded: false,
  loading: false,
  /** @type {number | undefined} */
  timer: undefined,
};

function fallbackUrl() {
  const url = localStorage.getItem(KEYS.fallbackOverride) || localStorage.getItem(KEYS.serverFallback) || "";
  return url.replace(/\/+$/, "");
}

/**
 * @param {string} base "" for this server, otherwise the fallback origin
 * @param {string} path
 * @param {RequestInit} init
 * @param {number} timeoutMs
 */
async function call(base, path, init, timeoutMs) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  const primary = base === "";
  /** @type {Response} */
  let response;
  try {
    response = await fetch(base + path, {
      ...init,
      signal: controller.signal,
      cache: "no-store",
      // On this origin, a redirect means the auth proxy wants a fresh sign-in.
      redirect: primary ? "manual" : "follow",
      credentials: primary ? "same-origin" : "omit",
    });
  } catch (error) {
    throw new Unreachable(String(error));
  } finally {
    clearTimeout(timer);
  }
  if (response.type === "opaqueredirect" || (primary && response.status === 401)) {
    throw new AuthRequired("sign-in required");
  }
  if (response.status >= 500) throw new Unreachable(`HTTP ${response.status}`);
  const type = response.headers.get("content-type") || "";
  if (!type.includes("application/json")) {
    // An HTML page here is a login form or an error page from a proxy.
    if (primary && response.ok) throw new AuthRequired("sign-in required");
    throw new Unreachable(`unexpected ${type || "response"} (HTTP ${response.status})`);
  }
  const body = await response.json();
  if (!response.ok) throw new ApiError(body.error || `HTTP ${response.status}`, response.status);
  return body;
}

/**
 * Sends a request to this server, or to the fallback if this one is down.
 * Auth and API errors never fall back: they need the user, not another server.
 * @param {string} path
 * @param {RequestInit} init
 * @param {number} timeoutMs
 */
async function request(path, init, timeoutMs) {
  const fallback = fallbackUrl();
  const primaryDown = Date.now() < Number(localStorage.getItem(KEYS.primaryDownUntil) || 0);
  if (!fallback || !primaryDown) {
    try {
      const body = await call("", path, init, timeoutMs);
      localStorage.removeItem(KEYS.primaryDownUntil);
      return { body, via: /** @type {const} */ ("primary") };
    } catch (error) {
      if (!(error instanceof Unreachable) || !fallback) throw error;
      localStorage.setItem(KEYS.primaryDownUntil, String(Date.now() + PRIMARY_DOWN_MS));
    }
  }
  try {
    const body = await call(fallback, path, init, timeoutMs);
    return { body, via: /** @type {const} */ ("fallback") };
  } catch (error) {
    if (error instanceof ApiError || error instanceof Unreachable) {
      error.message = `Fallback server: ${error.message}`;
    }
    throw error;
  }
}

async function loadConfig() {
  try {
    const config = await call("", "/api/config", {}, LIST_TIMEOUT_MS);
    state.primaryInstance = config.instance || "";
    state.version = config.version || "";
    if (config.fallback_url) localStorage.setItem(KEYS.serverFallback, config.fallback_url);
    else localStorage.removeItem(KEYS.serverFallback);
  } catch {
    // Offline or signed out: keep the remembered fallback.
  }
}

async function refresh() {
  if (state.loading) return;
  state.loading = true;
  $("refresh").classList.add("spinning");
  try {
    const { body, via } = await request("/api/machines", {}, LIST_TIMEOUT_MS);
    // Picture URLs are relative to whichever server answered.
    const base = via === "fallback" ? fallbackUrl() : "";
    for (const m of /** @type {Machine[]} */ (body.machines)) {
      if (!m.images) continue;
      if (m.images.awake) m.images.awake = base + m.images.awake;
      if (m.images.asleep) m.images.asleep = base + m.images.asleep;
    }
    state.machines = body.machines;
    state.instance = body.instance;
    state.via = via;
    if (via === "primary") state.primaryInstance = body.instance;
    state.staleAt = null;
    localStorage.setItem(KEYS.snapshot, Snapshot.encode(body.machines, { instance: body.instance, via }, Date.now()));
    localStorage.removeItem(KEYS.legacyMachines);
    announceResults();
    hideBanner();
  } catch (error) {
    state.via = null;
    if (error instanceof AuthRequired) {
      showBanner("Your sign-in has expired.", "Sign in", () => location.reload());
    } else if (error instanceof Unreachable) {
      showBanner(
        fallbackUrl()
          ? "Neither the server nor the fallback is reachable. Are you on Tailscale?"
          : "The server is unreachable and no fallback is configured.",
      );
    } else {
      showBanner(error instanceof Error ? error.message : String(error));
    }
    // Keep showing the last known state, marked as such, rather than blanking every tile.
    if (!restoreSnapshot()) for (const m of state.machines) m.awake = null;
  } finally {
    state.loading = false;
    state.loaded = true;
    $("refresh").classList.remove("spinning");
    render();
    schedule();
  }
}

function schedule() {
  clearTimeout(state.timer);
  if (document.hidden) return;
  const busy = state.localPending.size > 0 || state.machines.some((m) => m.pending);
  state.timer = setTimeout(refresh, busy ? BUSY_REFRESH_MS : IDLE_REFRESH_MS);
}

/** Shows the last saved machine list as a remembered state. False when there isn't one. */
function restoreSnapshot() {
  const saved = Snapshot.restore(localStorage.getItem(KEYS.snapshot), Date.now());
  if (!saved) return false;
  state.machines = saved.machines;
  state.staleAt = saved.at;
  return true;
}

/** Toasts results that finished since the last refresh, but not ones from before the app opened. */
function announceResults() {
  const first = state.seenResults.size === 0 && !state.loaded;
  for (const m of state.machines) {
    const r = m.last_result;
    if (!r) continue;
    const key = `${m.id}:${r.action}:${r.at}`;
    if (state.seenResults.has(key)) continue;
    state.seenResults.add(key);
    if (!first) toast(`${m.name}: ${r.message}`, !r.ok);
  }
}

/** @param {Machine} m @param {"wake" | "sleep"} action */
async function act(m, action) {
  // The list may have been refreshed, or fallen back to remembered state, while a sheet was open.
  if (state.staleAt !== null) {
    toast(`Couldn't ${action} ${m.name}: its current state isn't known yet.`, true);
    return;
  }
  m = state.machines.find((x) => x.id === m.id) || m;
  state.localPending.set(m.id, action);
  render();
  try {
    await request(
      `/api/machines/${encodeURIComponent(m.id)}/${action}`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-Wake-Web": "1" },
        body: "{}",
      },
      ACTION_TIMEOUT_MS,
    );
    // The server now tracks it; show its pending state until the next refresh.
    state.localPending.delete(m.id);
    m.pending = action;
  } catch (error) {
    state.localPending.delete(m.id);
    if (error instanceof AuthRequired) {
      showBanner("Your sign-in has expired.", "Sign in", () => location.reload());
    } else {
      toast(`Couldn't ${action} ${m.name}: ${error instanceof Error ? error.message : error}`, true);
    }
  }
  render();
  clearTimeout(state.timer);
  state.timer = setTimeout(refresh, 500);
}

/** @param {Machine} m */
function onTap(m) {
  const pending = m.pending || state.localPending.get(m.id);
  if (state.staleAt !== null && !pending) {
    // Remembered state may be out of date; don't act on it.
    if (state.loading) toast("Checking status…");
    else refresh();
  } else if (pending) {
    toast(`${pending === "wake" ? "Waking" : "Putting"} ${m.name}${pending === "sleep" ? " to sleep" : ""}…`);
  } else if (m.awake === null) {
    refresh();
  } else if (!m.awake) {
    if (m.can_wake) act(m, "wake");
    else toast(`${m.name} can't be woken from here.`);
  } else if (m.can_sleep && !m.is_self) {
    actionSheet({
      title: `Put ${m.name} to sleep?`,
      message: "You can wake it again from here.",
      confirm: "Sleep",
    }).then((ok) => ok && act(m, "sleep"));
  } else {
    toast(`${m.name} is awake. wake can't put it to sleep.`);
  }
}

/** @param {number} secs */
function formatUptime(secs) {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  return `${Math.max(m, 1)}m`;
}

/**
 * Total uptime, worth showing next to the awake time only after a resume that
 * left them meaningfully apart.
 * @param {Machine} m
 */
function sinceBoot(m) {
  if (m.woke_from !== "resume" || m.awake_secs == null || m.uptime_secs == null) return null;
  const gap = m.uptime_secs - m.awake_secs;
  return gap >= Math.max(300, m.uptime_secs * 0.1) ? m.uptime_secs : null;
}

const ART = {
  desktop: `<svg viewBox="0 0 64 64"><defs><linearGradient id="dt-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3d9bff"/><stop offset="1" stop-color="#0a5fd8"/></linearGradient><linearGradient id="dt-al" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fbfbfd"/><stop offset="1" stop-color="#c7cad3"/></linearGradient><linearGradient id="dt-gr" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3a3a3e"/><stop offset="1" stop-color="#18181a"/></linearGradient></defs><rect width="64" height="64" rx="14" fill="url(#dt-bg)"/><rect width="64" height="32" rx="14" fill="#fff" opacity=".12"/><ellipse cx="32" cy="53" rx="15" ry="2.6" fill="#000" opacity=".22"/><path d="M28 41h8l1.5 9h-11z" fill="url(#dt-al)"/><rect x="21" y="49" width="22" height="3.5" rx="1.75" fill="url(#dt-al)"/><rect x="8" y="13" width="48" height="31" rx="4" fill="url(#dt-gr)"/><rect x="10.5" y="15.5" width="43" height="24.5" rx="1.8" fill="#8fd0ff"/><path d="M10.5 33c9-7 17 3 26-3s12-6 17-4v12.2a1.8 1.8 0 0 1-1.8 1.8H12.3a1.8 1.8 0 0 1-1.8-1.8z" fill="#3f8cff"/><path d="M10.5 37c10-5 19 2 28-2s11-3 15-2v5.2a1.8 1.8 0 0 1-1.8 1.8H12.3a1.8 1.8 0 0 1-1.8-1.8z" fill="#2563d9"/></svg>`,
  mac: `<svg viewBox="0 0 64 64"><defs><linearGradient id="mc-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#7d7aff"/><stop offset="1" stop-color="#4440c8"/></linearGradient><linearGradient id="mc-al" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fbfbfd"/><stop offset="1" stop-color="#c7cad3"/></linearGradient><linearGradient id="mc-gr" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3a3a3e"/><stop offset="1" stop-color="#18181a"/></linearGradient></defs><rect width="64" height="64" rx="14" fill="url(#mc-bg)"/><rect width="64" height="32" rx="14" fill="#fff" opacity=".12"/><ellipse cx="32" cy="48.5" rx="19" ry="2.6" fill="#000" opacity=".22"/><path d="M17 21h30a4 4 0 0 1 3.6 2.4L52 27H12l1.4-3.6A4 4 0 0 1 17 21z" fill="#f4f5f8"/><path d="M12 27h40v15a5 5 0 0 1-5 5H17a5 5 0 0 1-5-5z" fill="url(#mc-al)"/><rect x="12" y="27" width="40" height="1.2" fill="#fff"/><rect x="18" y="35" width="1.8" height="4.4" rx=".9" fill="#5b5f6b"/><rect x="22" y="35" width="1.8" height="4.4" rx=".9" fill="#5b5f6b"/><rect x="27" y="36.3" width="9" height="1.8" rx=".9" fill="#5b5f6b"/><circle cx="46" cy="41.5" r="1.1" fill="#fff"/></svg>`,
  server: `<svg viewBox="0 0 64 64"><defs><linearGradient id="sv-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffae3d"/><stop offset="1" stop-color="#f05a28"/></linearGradient><linearGradient id="sv-al" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fbfbfd"/><stop offset="1" stop-color="#c7cad3"/></linearGradient><linearGradient id="sv-gr" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3a3a3e"/><stop offset="1" stop-color="#18181a"/></linearGradient></defs><rect width="64" height="64" rx="14" fill="url(#sv-bg)"/><rect width="64" height="32" rx="14" fill="#fff" opacity=".12"/><ellipse cx="32" cy="54" rx="15" ry="2.6" fill="#000" opacity=".22"/><rect x="18" y="9" width="28" height="44" rx="4.5" fill="url(#sv-gr)"/><rect x="18" y="9" width="28" height="1.2" rx=".6" fill="#5a5a60"/><rect x="21.5" y="13" width="21" height="6" rx="1.6" fill="#48484d"/><rect x="24" y="15.4" width="11" height="1.2" rx=".6" fill="#2a2a2d"/><circle cx="39" cy="16" r="1.2" fill="#34d466"/><rect x="21.5" y="21" width="21" height="6" rx="1.6" fill="#48484d"/><rect x="24" y="23.4" width="11" height="1.2" rx=".6" fill="#2a2a2d"/><circle cx="39" cy="24" r="1.2" fill="#34d466"/><rect x="21.5" y="29" width="21" height="6" rx="1.6" fill="#48484d"/><rect x="24" y="31.4" width="11" height="1.2" rx=".6" fill="#2a2a2d"/><circle cx="39" cy="32" r="1.2" fill="#34d466"/><rect x="24" y="40" width="1.4" height="9" rx=".7" fill="#2a2a2d"/><rect x="27.5" y="40" width="1.4" height="9" rx=".7" fill="#2a2a2d"/><rect x="31" y="40" width="1.4" height="9" rx=".7" fill="#2a2a2d"/><rect x="34.5" y="40" width="1.4" height="9" rx=".7" fill="#2a2a2d"/><rect x="38" y="40" width="1.4" height="9" rx=".7" fill="#2a2a2d"/></svg>`,
  console: `<svg viewBox="0 0 64 64"><defs><linearGradient id="cs-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#c56cf0"/><stop offset="1" stop-color="#7b2fd6"/></linearGradient><linearGradient id="cs-al" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fbfbfd"/><stop offset="1" stop-color="#c7cad3"/></linearGradient><linearGradient id="cs-gr" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3a3a3e"/><stop offset="1" stop-color="#18181a"/></linearGradient></defs><rect width="64" height="64" rx="14" fill="url(#cs-bg)"/><rect width="64" height="32" rx="14" fill="#fff" opacity=".12"/><ellipse cx="32" cy="51.5" rx="17" ry="2.6" fill="#000" opacity=".22"/><path d="M19.5 16h25a3 3 0 0 1 2.6 1.5L49 21H15l1.9-3.5A3 3 0 0 1 19.5 16z" fill="#4a4a50"/><rect x="15" y="21" width="34" height="29" rx="4.5" fill="url(#cs-gr)"/><rect x="15" y="21" width="34" height="1" fill="#5a5a60"/><rect x="19.5" y="40.6" width="25" height="5.2" rx="2.6" fill="#7ff0ff" opacity=".28"/><rect x="21" y="42" width="22" height="2.4" rx="1.2" fill="#b8f7ff"/><circle cx="43.5" cy="26.5" r="1" fill="#9a9aa2"/></svg>`,
  generic: `<svg viewBox="0 0 64 64"><defs><linearGradient id="gn-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#5ad8c8"/><stop offset="1" stop-color="#16a39a"/></linearGradient><linearGradient id="gn-al" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fbfbfd"/><stop offset="1" stop-color="#c7cad3"/></linearGradient><linearGradient id="gn-gr" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3a3a3e"/><stop offset="1" stop-color="#18181a"/></linearGradient></defs><rect width="64" height="64" rx="14" fill="url(#gn-bg)"/><rect width="64" height="32" rx="14" fill="#fff" opacity=".12"/><circle cx="32" cy="33" r="17" fill="#fff" opacity=".95"/><path d="M32 23.5v9M25.6 27.5a9.5 9.5 0 1 0 12.8 0" stroke="#16a39a" stroke-width="3.4" fill="none" stroke-linecap="round"/></svg>`,
};

/** @param {string} tag @param {string} className @param {string} [text] */
function el(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function render() {
  if (state.dragging) return;
  const container = $("machines");
  const machines = ordered(state.machines);
  const ids = new Set(machines.map((m) => m.id));
  for (const [id, tile] of tiles) {
    if (!ids.has(id)) {
      tile.card.remove();
      tiles.delete(id);
    }
  }
  for (const m of machines) {
    const tile = tileFor(m);
    updateTile(tile, m);
    container.append(tile.card);
  }

  const source = $("source");
  source.className = "";
  if (state.via === "primary") {
    source.textContent = `Served by ${state.instance}`;
  } else if (state.via === "fallback") {
    const primary = state.primaryInstance || "primary server";
    source.textContent = `Served by ${state.instance} · ${primary} unreachable`;
    source.className = "fallback";
  } else {
    const checking = state.loading || !state.loaded;
    source.textContent = checking ? "Connecting…" : "Offline";
    if (state.staleAt !== null) {
      source.textContent = `${checking ? "Checking…" : "Offline"} · as of ${Snapshot.ago(Date.now() - state.staleAt)}`;
    }
  }
}

/** @typedef {{card: HTMLButtonElement, picture: HTMLElement, name: HTMLElement, desc: HTMLElement,
 *   label: HTMLElement, total: HTMLElement, hint: HTMLElement, pictureKey: string}} Tile */

/** Tiles are kept across renders so pictures don't reload and a dragged tile stays put. */
/** @type {Map<string, Tile>} */
const tiles = new Map();

/** @param {Machine} m @returns {Tile} */
function tileFor(m) {
  const existing = tiles.get(m.id);
  if (existing) return existing;
  const card = /** @type {HTMLButtonElement} */ (el("button", "machine"));
  card.type = "button";
  card.dataset.id = m.id;
  const art = el("div", "art");
  const picture = el("div", "picture");
  const zzz = el("span", "zzz");
  zzz.setAttribute("aria-hidden", "true");
  for (const letter of ["z", "z", "Z"]) zzz.append(el("span", "", letter));
  art.append(picture, zzz);
  const name = el("div", "name");
  const desc = el("div", "desc");
  const status = el("div", "state");
  const label = el("span", "label");
  status.append(el("span", "dot"), label);
  const total = el("div", "total");
  const hint = el("div", "hint");
  card.append(art, name, desc, status, total, hint);
  card.addEventListener("click", () => {
    const current = state.machines.find((x) => x.id === m.id);
    if (current) onTap(current);
  });
  const tile = { card, picture, name, desc, label, total, hint, pictureKey: "" };
  tiles.set(m.id, tile);
  return tile;
}

/** @param {Tile} tile @param {Machine} m */
function updateTile(tile, m) {
  const pending = m.pending || state.localPending.get(m.id) || null;
  const awake = m.awake === null ? "unknown" : m.awake ? "awake" : "asleep";
  const stale = state.staleAt !== null;
  const actionable =
    !stale && !pending && ((m.awake === false && m.can_wake) || (m.awake && m.can_sleep && !m.is_self));
  tile.card.className =
    `machine ${awake}${pending ? " pending" : ""}${!actionable && !pending ? " disabled" : ""}${stale ? " stale" : ""}`;
  tile.name.textContent = m.name;
  tile.desc.textContent = m.description;

  // Asleep: the asleep picture if there is one, otherwise the awake one in grayscale.
  let src = null;
  let grey = true;
  if (m.awake === false && m.images?.asleep) {
    src = m.images.asleep;
    grey = false;
  } else if (m.images?.awake) {
    src = m.images.awake;
  }
  const key = src || `builtin:${m.icon}`;
  if (tile.pictureKey !== key) {
    tile.pictureKey = key;
    const builtin = () => {
      tile.picture.innerHTML = ART[/** @type {keyof typeof ART} */ (m.icon)] || ART.generic;
    };
    if (src) {
      const img = document.createElement("img");
      img.alt = "";
      img.decoding = "async";
      img.draggable = false;
      img.addEventListener("error", builtin, { once: true });
      img.src = src;
      tile.picture.replaceChildren(img);
    } else {
      builtin();
    }
  }
  tile.picture.classList.toggle("grey", grey);

  let label;
  if (pending === "wake") label = "Waking…";
  else if (pending === "sleep") label = "Going to sleep…";
  else if (m.awake === null) label = state.via ? "Not responding" : "Unknown";
  else if (m.awake) {
    const secs = m.awake_secs ?? m.uptime_secs;
    label = secs != null ? `Awake · ${formatUptime(secs)}` : "Awake";
  } else label = "Asleep";
  tile.label.textContent = label;
  const total = !pending && m.awake ? sinceBoot(m) : null;
  tile.total.textContent = total != null ? `Up ${formatUptime(total)}` : "";

  let hint = "";
  let hintError = false;
  if (!pending && m.last_result && !m.last_result.ok && Date.now() / 1000 - m.last_result.at < 600) {
    hint = m.last_result.message;
    hintError = true;
  } else if (stale) hint = "";
  else if (!pending && m.awake === false && m.can_wake) hint = "Tap to wake";
  else if (!pending && m.awake && m.can_sleep && !m.is_self) hint = "Tap to sleep";
  tile.hint.textContent = hint;
  tile.hint.className = `hint${hintError ? " error" : ""}`;
  let spoken = total != null ? `${label}, up ${formatUptime(total)} since boot` : label;
  if (stale) spoken += ", last known";
  tile.card.setAttribute("aria-label", `${m.name}, ${spoken}`);
}

/** The server's order, rearranged by the order saved on this device. */
/** @param {Machine[]} machines */
function ordered(machines) {
  /** @type {string[]} */
  let order = [];
  try {
    order = JSON.parse(localStorage.getItem(KEYS.order) || "[]");
  } catch {
    // Ignore a corrupt saved order.
  }
  const rank = (/** @type {string} */ id) => {
    const i = order.indexOf(id);
    return i < 0 ? Infinity : i;
  };
  return machines
    .map((m, i) => ({ m, i }))
    .sort((a, b) => rank(a.m.id) - rank(b.m.id) || a.i - b.i)
    .map((x) => x.m);
}

/** @param {string} message @param {string} [buttonLabel] @param {() => void} [onClick] */
function showBanner(message, buttonLabel, onClick) {
  const banner = $("banner");
  banner.replaceChildren(document.createTextNode(message));
  if (buttonLabel && onClick) {
    const button = el("button", "", buttonLabel);
    button.addEventListener("click", onClick);
    banner.append(button);
  }
  banner.hidden = false;
}

function hideBanner() {
  $("banner").hidden = true;
}

/** @type {number | undefined} */
let toastTimer;
/** @param {string} message @param {boolean} [isError] */
function toast(message, isError = false) {
  const node = $("toast");
  node.textContent = message;
  node.className = `material${isError ? " error" : ""}`;
  node.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (node.hidden = true), 4000);
}

/**
 * An iOS-style action sheet. Resolves true when the action is chosen.
 * @param {{title: string, message: string, confirm: string}} options
 * @returns {Promise<boolean>}
 */
function actionSheet({ title, message, confirm }) {
  const sheet = $("action-sheet");
  const confirmButton = $("action-sheet-confirm");
  const cancelButton = $("action-sheet-cancel");
  const scrim = /** @type {HTMLElement} */ (sheet.querySelector(".action-sheet-scrim"));
  $("action-sheet-title").textContent = title;
  $("action-sheet-message").textContent = message;
  confirmButton.textContent = confirm;
  sheet.hidden = false;
  confirmButton.focus();
  return new Promise((resolve) => {
    /** @param {boolean} result */
    const done = (result) => {
      sheet.hidden = true;
      confirmButton.removeEventListener("click", yes);
      cancelButton.removeEventListener("click", no);
      scrim.removeEventListener("click", no);
      document.removeEventListener("keydown", onKey);
      resolve(result);
    };
    const yes = () => done(true);
    const no = () => done(false);
    const onKey = (/** @type {KeyboardEvent} */ e) => {
      if (e.key === "Escape") no();
    };
    confirmButton.addEventListener("click", yes);
    cancelButton.addEventListener("click", no);
    scrim.addEventListener("click", no);
    document.addEventListener("keydown", onKey);
  });
}

function setupPullToRefresh() {
  const pull = $("pull");
  let startY = -1;
  let armed = false;
  window.addEventListener(
    "touchstart",
    (e) => {
      startY = window.scrollY <= 0 ? e.touches[0].clientY : -1;
      armed = false;
    },
    { passive: true },
  );
  window.addEventListener(
    "touchmove",
    (e) => {
      if (startY < 0) return;
      armed = !state.dragging && e.touches[0].clientY - startY > 70;
      pull.classList.toggle("visible", armed);
    },
    { passive: true },
  );
  window.addEventListener("touchend", () => {
    if (armed) refresh();
    armed = false;
    startY = -1;
    pull.classList.remove("visible");
  });
}

/**
 * Touch and hold a tile, then drag it to a new place. A quick tap still acts on the
 * machine, and moving before the hold completes scrolls as usual.
 */
function setupReorder() {
  const container = $("machines");
  /** @type {{card: HTMLElement, x: number, y: number, timer: number} | null} */
  let press = null;
  /**
   * `slots` are the tiles' rectangles (relative to the grid) when the drag began and `order`
   * lists, slot by slot, which of the original `cards` sits there now.
   * @type {{card: HTMLElement, from: number, at: number, grabX: number, grabY: number,
   *   cards: HTMLElement[], slots: {left: number, top: number, right: number, bottom: number}[],
   *   order: number[]} | null}
   */
  let drag = null;
  let suppressClick = false;

  const cancelPress = () => {
    if (press) clearTimeout(press.timer);
    press = null;
  };

  /** @param {number} x @param {number} y */
  const local = (x, y) => {
    const box = container.getBoundingClientRect();
    return { x: x - box.left, y: y - box.top };
  };

  /** @param {number} x @param {number} y */
  const place = (x, y) => {
    if (!drag) return;
    const p = local(x, y);
    const home = drag.slots[drag.from];
    const dx = p.x - drag.grabX - home.left;
    const dy = p.y - drag.grabY - home.top;
    drag.card.style.transform = `translate(${dx}px, ${dy}px) scale(1.06)`;
  };

  /** @param {number} x @param {number} y */
  const start = (x, y) => {
    if (!press) return;
    const card = press.card;
    press = null;
    const box = container.getBoundingClientRect();
    const cards = /** @type {HTMLElement[]} */ ([...container.children]);
    const slots = cards.map((c) => {
      const r = c.getBoundingClientRect();
      return { left: r.left - box.left, top: r.top - box.top, right: r.right - box.left, bottom: r.bottom - box.top };
    });
    const from = cards.indexOf(card);
    const p = local(x, y);
    drag = {
      card,
      from,
      at: from,
      grabX: p.x - slots[from].left,
      grabY: p.y - slots[from].top,
      cards,
      slots,
      order: cards.map((_, i) => i),
    };
    state.dragging = true;
    card.classList.add("lifted");
    container.classList.add("reordering");
    place(x, y);
  };

  /** @param {number} x @param {number} y */
  const move = (x, y) => {
    if (!drag) return;
    const p = local(x, y);
    const at = Reorder.slotAt(drag.slots, p.x, p.y, drag.at);
    if (at !== drag.at) {
      const d = drag;
      d.order = Reorder.moveItem(d.order, d.at, at);
      d.at = at;
      // Slide the other tiles toward their new slots; the DOM order only changes on drop.
      d.order.forEach((i, slot) => {
        if (i === d.from) return;
        const was = d.slots[i];
        const now = d.slots[slot];
        d.cards[i].style.transform = slot === i ? "" : `translate(${now.left - was.left}px, ${now.top - was.top}px)`;
      });
    }
    place(x, y);
  };

  const end = () => {
    cancelPress();
    if (!drag) return;
    const { card: dragged, cards, order } = drag;
    const lifted = dragged.getBoundingClientRect();
    // Commit the new order with every tile where it already appears, so nothing jumps.
    for (const c of cards) {
      c.style.transition = "none";
      c.style.transform = "";
    }
    for (const i of order) container.append(cards[i]);
    const home = dragged.getBoundingClientRect();
    const dx = (lifted.left + lifted.right - home.left - home.right) / 2;
    const dy = (lifted.top + lifted.bottom - home.top - home.bottom) / 2;
    dragged.style.transform = `translate(${dx}px, ${dy}px) scale(1.06)`;
    dragged.getBoundingClientRect();
    for (const c of cards) c.style.transition = "";
    dragged.style.transform = "";
    dragged.classList.remove("lifted");
    container.classList.remove("reordering");
    const ids = [...container.children].map((c) => /** @type {HTMLElement} */ (c).dataset.id);
    localStorage.setItem(KEYS.order, JSON.stringify(ids));
    drag = null;
    state.dragging = false;
    suppressClick = true;
    setTimeout(() => (suppressClick = false), 0);
    render();
  };

  container.addEventListener("pointerdown", (e) => {
    const card = /** @type {HTMLElement | null} */ (/** @type {HTMLElement} */ (e.target).closest(".machine"));
    if (!card || e.button > 0 || drag) return;
    const { clientX: x, clientY: y } = e;
    press = { card, x, y, timer: setTimeout(() => start(x, y), LONG_PRESS_MS) };
  });
  window.addEventListener("pointermove", (e) => {
    if (press && Math.hypot(e.clientX - press.x, e.clientY - press.y) > PRESS_SLOP_PX) cancelPress();
    if (drag) {
      e.preventDefault();
      move(e.clientX, e.clientY);
    }
  });
  window.addEventListener("pointerup", end);
  window.addEventListener("pointercancel", end);
  // Once a tile is lifted, the finger drags it instead of scrolling the page.
  window.addEventListener(
    "touchmove",
    (e) => {
      if (drag) e.preventDefault();
    },
    { passive: false },
  );
  container.addEventListener("contextmenu", (e) => e.preventDefault());
  container.addEventListener(
    "click",
    (e) => {
      if (suppressClick || drag) {
        e.stopPropagation();
        e.preventDefault();
        suppressClick = false;
      }
    },
    true,
  );
}

function setupSettings() {
  const dialog = /** @type {HTMLDialogElement} */ ($("settings"));
  const input = /** @type {HTMLInputElement} */ ($("fallback-input"));
  $("settings-button").addEventListener("click", () => {
    input.value = localStorage.getItem(KEYS.fallbackOverride) || "";
    input.placeholder = localStorage.getItem(KEYS.serverFallback) || "https://no-face.example.ts.net";
    $("about-instance").textContent = state.instance || "—";
    $("about-primary").textContent = state.primaryInstance || "—";
    $("about-version").textContent = state.version || "—";
    dialog.returnValue = "";
    dialog.showModal();
  });
  // Return/Go on the keyboard means Done, not the first button (Cancel).
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      dialog.close("save");
    }
  });
  $("reset-order").addEventListener("click", () => {
    localStorage.removeItem(KEYS.order);
    render();
    toast("Tiles are back in the default order.");
  });
  dialog.addEventListener("close", () => {
    if (dialog.returnValue !== "save") return;
    const value = input.value.trim().replace(/\/+$/, "");
    if (value) localStorage.setItem(KEYS.fallbackOverride, value);
    else localStorage.removeItem(KEYS.fallbackOverride);
    localStorage.removeItem(KEYS.primaryDownUntil);
    refresh();
  });
}

function init() {
  // Open on the last known state while the first refresh checks it.
  if (!restoreSnapshot()) {
    try {
      const cached = JSON.parse(localStorage.getItem(KEYS.legacyMachines) || "[]");
      state.machines = cached.map((/** @type {Machine} */ m) => ({ ...m, awake: null, pending: null }));
    } catch {
      state.machines = [];
    }
  }
  render();
  $("refresh").addEventListener("click", () => {
    localStorage.removeItem(KEYS.primaryDownUntil);
    refresh();
  });
  document.addEventListener("visibilitychange", () => {
    // Pausing the CSS animations stops the compositor work while the app is in the background.
    document.documentElement.classList.toggle("hidden", document.hidden);
    if (document.hidden) clearTimeout(state.timer);
    else refresh();
  });
  setupPullToRefresh();
  setupReorder();
  setupSettings();
  if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});
  loadConfig().finally(refresh);
}

init();
