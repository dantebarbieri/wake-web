// @ts-check
// Wake PWA: lists the machines known to wake and wakes or sleeps them through
// the wake-web API. Tries this server first and falls back to another
// wake-web instance (e.g. no-face over Tailscale) when this one is down.

const KEYS = {
  fallbackOverride: "wake.fallbackOverride",
  serverFallback: "wake.serverFallback",
  primaryDownUntil: "wake.primaryDownUntil",
  machines: "wake.machines",
};
const LIST_TIMEOUT_MS = 8000;
const ACTION_TIMEOUT_MS = 6000;
// After the primary fails, go straight to the fallback for a while.
const PRIMARY_DOWN_MS = 60_000;
const IDLE_REFRESH_MS = 20_000;
const BUSY_REFRESH_MS = 2_000;

/** @typedef {{id: string, name: string, description: string, icon: string, can_wake: boolean,
 *   can_sleep: boolean, is_self: boolean, awake: boolean | null, uptime_secs: number | null,
 *   pending: "wake" | "sleep" | null,
 *   last_result: {action: string, ok: boolean, message: string, at: number} | null}} Machine */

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
    state.machines = body.machines;
    state.instance = body.instance;
    state.via = via;
    if (via === "primary") state.primaryInstance = body.instance;
    localStorage.setItem(KEYS.machines, JSON.stringify(body.machines));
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
    for (const m of state.machines) m.awake = null;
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
  if (pending) {
    toast(`${pending === "wake" ? "Waking" : "Putting"} ${m.name}${pending === "sleep" ? " to sleep" : ""}…`);
  } else if (m.awake === null) {
    refresh();
  } else if (!m.awake) {
    if (m.can_wake) act(m, "wake");
    else toast(`${m.name} can't be woken from here.`);
  } else if (m.is_self) {
    toast(`${m.name} is serving this app.`);
  } else if (m.can_sleep) {
    if (confirm(`Put ${m.name} to sleep?`)) act(m, "sleep");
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

const ART = {
  desktop: `<svg viewBox="0 0 64 64"><rect x="6" y="10" width="52" height="34" rx="4" fill="#4f7cff"/><rect x="10" y="14" width="44" height="26" rx="2" fill="#9fd0ff"/><rect x="27" y="44" width="10" height="8" fill="#7d8597"/><rect x="18" y="52" width="28" height="4" rx="2" fill="#a0a7b8"/></svg>`,
  mac: `<svg viewBox="0 0 64 64"><rect x="10" y="22" width="44" height="26" rx="7" fill="#d9dde6"/><rect x="10" y="22" width="44" height="6" rx="3" fill="#f2f4f8"/><circle cx="20" cy="40" r="2" fill="#5b6273"/><rect x="28" y="38" width="16" height="3" rx="1.5" fill="#8a91a3"/></svg>`,
  server: `<svg viewBox="0 0 64 64"><rect x="10" y="8" width="44" height="14" rx="3" fill="#ff7a3d"/><rect x="10" y="25" width="44" height="14" rx="3" fill="#ff9a52"/><rect x="10" y="42" width="44" height="14" rx="3" fill="#ffb86b"/><circle cx="18" cy="15" r="2.5" fill="#4cd37b"/><circle cx="18" cy="32" r="2.5" fill="#4cd37b"/><circle cx="18" cy="49" r="2.5" fill="#4cd37b"/><rect x="28" y="13" width="20" height="4" rx="2" fill="#7a2e10"/><rect x="28" y="30" width="20" height="4" rx="2" fill="#7a2e10"/><rect x="28" y="47" width="20" height="4" rx="2" fill="#7a2e10"/></svg>`,
  console: `<svg viewBox="0 0 64 64"><path d="M14 22h36c6 0 10 6 10 16s-3 14-7 14c-5 0-7-8-11-8H22c-4 0-6 8-11 8-4 0-7-4-7-14s4-16 10-16z" fill="#8b5cf6"/><rect x="16" y="30" width="10" height="3" rx="1.5" fill="#efe7ff"/><rect x="19.5" y="26.5" width="3" height="10" rx="1.5" fill="#efe7ff"/><circle cx="44" cy="29" r="2.5" fill="#ff6b9a"/><circle cx="49" cy="34" r="2.5" fill="#4cd37b"/></svg>`,
  generic: `<svg viewBox="0 0 64 64"><rect x="12" y="12" width="40" height="40" rx="8" fill="#5bc0be"/><path d="M32 22v12M24.5 26a11 11 0 1 0 15 0" stroke="#11343a" stroke-width="4" fill="none" stroke-linecap="round"/></svg>`,
};

/** @param {string} tag @param {string} className @param {string} [text] */
function el(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function render() {
  const container = $("machines");
  container.replaceChildren();
  for (const m of state.machines) {
    const pending = m.pending || state.localPending.get(m.id) || null;
    const awake = m.awake === null ? "unknown" : m.awake ? "awake" : "asleep";
    const card = el("button", `machine ${awake}${pending ? " pending" : ""}`);
    card.type = "button";

    const art = el("div", "art");
    const picture = el("div", "picture");
    picture.innerHTML = ART[/** @type {keyof typeof ART} */ (m.icon)] || ART.generic;
    art.append(picture, el("span", "zzz", "z Z"));
    card.append(art, el("div", "name", m.name), el("div", "desc", m.description));
    if (m.is_self) card.append(el("span", "badge", "this server"));

    const status = el("div", "state");
    status.append(el("span", "dot"));
    let label;
    if (pending === "wake") label = "Waking…";
    else if (pending === "sleep") label = "Going to sleep…";
    else if (m.awake === null) label = state.via ? "Not responding" : "Unknown";
    else if (m.awake) label = m.uptime_secs != null ? `Awake · up ${formatUptime(m.uptime_secs)}` : "Awake";
    else label = "Asleep";
    status.append(document.createTextNode(label));
    card.append(status);

    let hint = "";
    let hintError = false;
    if (!pending && m.last_result && !m.last_result.ok && Date.now() / 1000 - m.last_result.at < 600) {
      hint = m.last_result.message;
      hintError = true;
    } else if (!pending && m.awake === false && m.can_wake) hint = "Tap to wake";
    else if (!pending && m.awake && m.can_sleep && !m.is_self) hint = "Tap to sleep";
    card.append(el("div", `hint${hintError ? " error" : ""}`, hint));

    const actionable = !pending && ((m.awake === false && m.can_wake) || (m.awake && m.can_sleep && !m.is_self));
    if (!actionable && !pending) card.classList.add("disabled");
    card.setAttribute("aria-label", `${m.name}, ${label}`);
    card.addEventListener("click", () => onTap(m));
    container.append(card);
  }

  const source = $("source");
  source.className = "";
  if (state.via === "primary") {
    source.textContent = `Served by ${state.instance}`;
  } else if (state.via === "fallback") {
    const primary = state.primaryInstance || "Primary server";
    source.textContent = `⚠ ${primary} unreachable · using ${state.instance} (fallback)`;
    source.className = "fallback";
  } else {
    source.textContent = state.loaded ? "Offline" : "Connecting…";
  }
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
  node.className = isError ? "error" : "";
  node.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (node.hidden = true), 4000);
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
      armed = e.touches[0].clientY - startY > 70;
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

function setupSettings() {
  const dialog = /** @type {HTMLDialogElement} */ ($("settings"));
  const input = /** @type {HTMLInputElement} */ ($("fallback-input"));
  $("settings-button").addEventListener("click", () => {
    input.value = localStorage.getItem(KEYS.fallbackOverride) || "";
    input.placeholder = localStorage.getItem(KEYS.serverFallback) || "https://no-face.example.ts.net";
    dialog.showModal();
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
  try {
    const cached = JSON.parse(localStorage.getItem(KEYS.machines) || "[]");
    state.machines = cached.map((/** @type {Machine} */ m) => ({ ...m, awake: null, pending: null }));
  } catch {
    state.machines = [];
  }
  render();
  $("refresh").addEventListener("click", () => {
    localStorage.removeItem(KEYS.primaryDownUntil);
    refresh();
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) clearTimeout(state.timer);
    else refresh();
  });
  setupPullToRefresh();
  setupSettings();
  if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});
  loadConfig().finally(refresh);
}

init();
