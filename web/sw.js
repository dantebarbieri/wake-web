// Keeps the app shell available when this server is down, so the app can
// still open and reach the fallback backend. The API itself is never cached.
const CACHE = "wake-web-__VERSION__";
// Pictures outlive app versions; their URLs change when the files do.
const IMAGES = "wake-web-images";
const SHELL = [
  "/",
  "/app.js",
  "/reorder.js",
  "/snapshot.js",
  "/styles.css",
  "/manifest.webmanifest",
  "/icons/icon.svg",
  "/icons/apple-touch-icon.png",
  "/icons/icon-192.png",
];
const NETWORK_TIMEOUT_MS = 4000;

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches.open(CACHE).then((cache) => cache.addAll(SHELL)).then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE && k !== IMAGES).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

function withTimeout(promise, ms) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timeout")), ms);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  const url = new URL(request.url);
  // Machine pictures (from this server or the fallback) are versioned by URL: cache first.
  if (request.method === "GET" && url.pathname.startsWith("/images/")) {
    event.respondWith(
      (async () => {
        const cache = await caches.open(IMAGES);
        const cached = await cache.match(request);
        if (cached) return cached;
        const response = await fetch(request);
        if (response.ok || response.type === "opaque") await cache.put(request, response.clone());
        return response;
      })(),
    );
    return;
  }
  if (request.method !== "GET" || url.origin !== self.location.origin || url.pathname.startsWith("/api/")) {
    return;
  }
  const key = request.mode === "navigate" ? "/" : url.pathname;
  event.respondWith(
    (async () => {
      const cache = await caches.open(CACHE);
      try {
        const response = await withTimeout(fetch(request), NETWORK_TIMEOUT_MS);
        // 5xx means the proxy is up but this server isn't: serve the cached shell.
        if (response.status >= 500) throw new Error(`server error ${response.status}`);
        if (response.ok && response.type === "basic" && !response.redirected) {
          await cache.put(key, response.clone());
        }
        // Anything else, including the auth proxy's sign-in redirect, goes to the page.
        return response;
      } catch (error) {
        const cached = await cache.match(key);
        if (cached) return cached;
        throw error;
      }
    })(),
  );
});
