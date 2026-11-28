// Keeps the app's own files so it opens instantly and can be installed.
// Data (sessions, terminals) always comes from the server.
const CACHE = 'mcscreen-__VERSION__';
const SHELL = ['/', '/app.css', '/app.js', '/vendor/xterm.js', '/vendor/xterm.css',
  '/vendor/addon-fit.js', '/manifest.webmanifest', '/icon-192.png', '/icon-512.png', '/api/info'];

self.addEventListener('install', (ev) => {
  ev.waitUntil(caches.open(CACHE).then((c) => c.addAll(SHELL)).then(() => self.skipWaiting()));
});

self.addEventListener('activate', (ev) => {
  ev.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()));
});

self.addEventListener('fetch', (ev) => {
  const url = new URL(ev.request.url);
  if (ev.request.method !== 'GET' || url.origin !== location.origin) return;
  if ((url.pathname.startsWith('/api/') && url.pathname !== '/api/info') || url.pathname === '/ws' || url.pathname === '/cert') return;
  // Newest from the server when reachable, the kept copy otherwise.
  ev.respondWith(
    fetch(ev.request)
      .then((res) => {
        if (res.ok) {
          const copy = res.clone();
          caches.open(CACHE).then((c) => c.put(ev.request, copy));
        }
        return res;
      })
      .catch(() => caches.match(ev.request, { ignoreSearch: true })));
});
