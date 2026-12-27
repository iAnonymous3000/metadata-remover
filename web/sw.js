// The distribution build sets this to the digest used in index.html.
const BUILD = '';
const ASSET_DIR = BUILD ? `assets-${BUILD}/` : '';
const CACHE_PREFIX = `metadata-remover:${self.registration.scope}:v`;
const CACHE_NAME = `${CACHE_PREFIX}${BUILD || 'dev'}`;
const ASSETS = [
    '.',
    'index.html',
    'manifest.webmanifest',
    'icon.svg',
    'icon-192.png',
    'icon-512.png',
    'css/style.css',
    'js/app.js',
    'js/content-options.js',
    'js/download-names.js',
    'js/file-lifecycle.js',
    'js/memory-budget.js',
    'js/metadata-modal.js',
    'js/metadata-summary.js',
    'js/sample-jpeg.js',
    'js/visual-verification-queue.js',
    'js/worker-errors.js',
    'js/worker-state.js',
    'js/worker.js',
    'js/zip-download.js',
    'wasm/metadata_remover.js',
    'wasm/metadata_remover_bg.wasm'
];

self.addEventListener('install', (event) => {
    event.waitUntil(installApp());
});

async function installApp() {
    // Pages can still have the previous app in the browser's HTTP cache.
    // Refresh every asset together before replacing the offline worker.
    const requests = ASSETS.map(path => {
        const asset = path.includes('/') ? ASSET_DIR + path : path;
        return new Request(new URL(asset, self.registration.scope), { cache: 'reload' });
    });
    const cache = await caches.open(CACHE_NAME);
    await cache.addAll(requests);
    // A CDN can return 200 for an older page during a deployment. Keep the
    // working offline copy if either entry point refers to another build.
    if (BUILD) {
        for (const path of ['.', 'index.html']) {
            const page = await cache.match(new URL(path, self.registration.scope).href);
            const html = await page?.text();
            if (!html?.includes(`src="${ASSET_DIR}js/app.js"`) ||
                !html.includes(`href="${ASSET_DIR}css/style.css"`)) {
                await caches.delete(CACHE_NAME);
                throw new Error('The page and local processor are from different builds.');
            }
        }
    }
    await self.skipWaiting();
}

async function removeOldAppCaches() {
    // CacheStorage is shared by every project hosted on this origin.
    const index = new URL('index.html', self.registration.scope).href;
    for (const key of await caches.keys()) {
        if (key === CACHE_NAME) continue;
        const ourVersion = key.startsWith(CACHE_PREFIX) && /^(?:\d+|[a-f0-9]{16}|dev)$/.test(key.slice(CACHE_PREFIX.length));
        const legacy = /^metadata-remover-v(?:[1-9]|1\d|2\d)$/.test(key);
        if (ourVersion || (legacy && await (await caches.open(key)).match(index))) {
            await caches.delete(key);
        }
    }
}

self.addEventListener('activate', (event) => {
    event.waitUntil(removeOldAppCaches().then(() => self.clients.claim()));
});

self.addEventListener('fetch', (event) => {
    const requestUrl = new URL(event.request.url);
    if (event.request.method !== 'GET' || requestUrl.origin !== location.origin
        || !requestUrl.href.startsWith(self.registration.scope)) {
        return;
    }

    if (event.request.mode === 'navigate' || event.request.headers.get('accept')?.includes('text/html')) {
        event.respondWith(networkFirst(event.request, new URL('.', self.registration.scope).toString(), event, {
            fallbackOnNonOk: true
        }));
        return;
    }

    event.respondWith(networkFirst(event.request, null, event, {
        fallbackOnNonOk: !isStrictNonOkAsset(requestUrl)
    }));
});

function networkFirst(request, fallbackUrl = null, event = null, {
    fallbackOnNonOk = true
} = {}) {
    const networkResponse = fetch(request);
    const cacheUpdate = networkResponse
        .then((response) => {
            // Keep the installed offline page with its own assets until an
            // entire update succeeds, even if a newer page is already live.
            if (!response.ok || fallbackUrl) return undefined;
            if (BUILD && !request.url.startsWith(self.registration.scope + ASSET_DIR)) return undefined;
            return caches.open(CACHE_NAME)
                .then((cache) => cache.put(request, response.clone()));
        })
        .catch(() => undefined);

    event?.waitUntil(cacheUpdate);

    return networkResponse
        .then((response) => {
            if (response.ok || !fallbackOnNonOk) return response;
            return cachedFallback(request, fallbackUrl)
                .then((fallback) => fallback.type === 'error' ? response : fallback);
        })
        .catch(() => cachedFallback(request, fallbackUrl));
}

function isStrictNonOkAsset(url) {
    return /\.(?:css|js|wasm|webmanifest|svg|png)$/i.test(url.pathname);
}

async function cachedFallback(request, fallbackUrl) {
    const cache = await caches.open(CACHE_NAME);
    const cached = await cache.match(request);
    if (cached) return cached;
    return (fallbackUrl && await cache.match(fallbackUrl)) || Response.error();
}
