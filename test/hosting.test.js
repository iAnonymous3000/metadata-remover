import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { constants } from 'node:fs';
import { access, appendFile, cp, mkdtemp, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';

test('GitHub Pages build does not ship inert custom header rules', async () => {
    await assert.rejects(
        access(new URL('../web/_headers', import.meta.url), constants.F_OK),
        { code: 'ENOENT' }
    );

    const readme = await readFile(new URL('../README.md', import.meta.url), 'utf8');
    assert.match(readme, /GitHub Pages deployment cannot apply .*`_headers` rules/);
    assert.match(readme, /Header-only protections such as HSTS, `frame-ancestors`/);
});

test('Pages CSP stays limited to meta-compatible directives', async () => {
    const html = await readFile(new URL('../web/index.html', import.meta.url), 'utf8');
    const csp = html.match(/<meta http-equiv="Content-Security-Policy" content="([^"]+)">/);

    assert.ok(csp, 'index.html should define a meta CSP for GitHub Pages');
    assert.doesNotMatch(csp[1], /\bframe-ancestors\b/);
    assert.doesNotMatch(csp[1], /\bsandbox\b/);
    assert.match(csp[1], /img-src 'self' blob:/);
    assert.match(html, /GitHub Pages cannot serve custom security headers from _headers/);
});

test('Pages CSP hash matches the inline structured data script', async () => {
    const html = await readFile(new URL('../web/index.html', import.meta.url), 'utf8');
    const csp = html.match(/<meta http-equiv="Content-Security-Policy" content="([^"]+)">/);
    const inlineScripts = [...html.matchAll(/<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/g)];

    assert.ok(csp, 'index.html should define a CSP');
    assert.equal(inlineScripts.length, 1, 'only the JSON-LD script should be inline');
    assert.doesNotMatch(csp[1], /'unsafe-inline'/);

    const hash = createHash('sha256').update(inlineScripts[0][1]).digest('base64');
    assert.match(csp[1], new RegExp(`'sha256-${escapeRegExp(hash)}'`));
});

test('service worker keeps runtime cache updates alive for fetch events', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');

    assert.match(sw, /'js\/content-options\.js'/);
    assert.match(sw, /'js\/download-names\.js'/);
    assert.match(sw, /'js\/file-lifecycle\.js'/);
    assert.match(sw, /'js\/memory-budget\.js'/);
    assert.match(sw, /'js\/metadata-modal\.js'/);
    assert.match(sw, /'js\/visual-verification-queue\.js'/);
    assert.match(sw, /'js\/worker-errors\.js'/);
    assert.match(sw, /'js\/worker-state\.js'/);
    assert.match(sw, /'js\/zip-download\.js'/);
    assert.match(sw, /networkFirst\(event\.request, new URL\('\.', self\.registration\.scope\)\.toString\(\), event, \{/);
    assert.match(sw, /fallbackOnNonOk: true/);
    assert.match(sw, /networkFirst\(event\.request, null, event, \{/);
    assert.match(sw, /fallbackOnNonOk: !isStrictNonOkAsset\(requestUrl\)/);
    assert.match(sw, /event\?\.waitUntil\(cacheUpdate\)/);
    assert.match(sw, /\.catch\(\(\) => undefined\)/);
});

async function siteBuilder(t) {
    const cwd = await mkdtemp(join(tmpdir(), 'metadata-site-'));
    t.after(() => rm(cwd, { recursive: true, force: true }));
    await cp(new URL('../web', import.meta.url), join(cwd, 'web'), { recursive: true });
    return async (change) => {
        if (change) await appendFile(join(cwd, 'web', change), '\n');
        const dist = join(cwd, 'dist');
        await rm(dist, { recursive: true, force: true });
        execFileSync(process.execPath, [fileURLToPath(new URL('../scripts/build-site.js', import.meta.url))], { cwd });
        const html = await readFile(join(dist, 'index.html'), 'utf8');
        const sw = await readFile(join(dist, 'sw.js'), 'utf8');
        const directory = html.match(/<script type="module" src="(assets-[a-f0-9]{16}\/)js\/app\.js">/)?.[1];
        assert.ok(directory, 'Version the entry point before the old service worker can load it');
        assert.ok(html.includes(`rel="stylesheet" href="${directory}css/style.css"`));
        return { directory, html, sw, dist };
    };
}

test('changing just a dependency changes the first page, worker, CSS and WASM URLs together', async (t) => {
    const build = await siteBuilder(t);
    const first = await build();
    assert.deepEqual(await build(), first);
    const versions = new Set([first.directory]);
    for (const path of ['js/file-lifecycle.js', 'js/worker.js', 'wasm/metadata_remover_bg.wasm', 'css/style.css']) {
        const { directory, dist } = await build(path);
        assert.ok(!versions.has(directory), path);
        versions.add(directory);
        for (const entry of ['js/app.js', 'js/worker.js', 'wasm/metadata_remover.js', 'wasm/metadata_remover_bg.wasm', 'css/style.css']) {
            await access(join(dist, directory, entry));
            await assert.rejects(access(join(dist, entry)), { code: 'ENOENT' });
        }
    }
});

test('the deployed offline copy matches every published asset and refuses a stale entry page', async (t) => {
    const build = await siteBuilder(t);
    const { html, sw, directory, dist } = await build();
    const scope = 'https://example.test/metadata-remover/';
    const entries = await readdir(dist, { recursive: true, withFileTypes: true });
    const published = entries.filter(e => e.isFile() && e.name !== 'sw.js')
        .map(e => join(e.parentPath, e.name).slice(dist.length + 1).replaceAll('\\', '/')).sort();
    const expected = [scope, ...published.map(path => scope + path)];
    let stale;
    let activated = 0;
    const cache = {
        async addAll(requests) {
            assert.deepEqual(Array.from(requests, r => r.url).sort(), expected);
            assert.ok(requests.every(r => r.cache === 'reload'));
        },
        async match(url) {
            return new Response(url === stale ? '<script src="js/app.js"></script>' : html);
        }
    };
    const { install, name } = runInNewContext(sw + '\n({install: installApp, name: CACHE_NAME})', {
        self: {
            registration: { scope },
            addEventListener() {},
            skipWaiting() { activated++; }
        },
        caches: {
            async open() { return cache; },
            async delete(key) { assert.equal(key, name); }
        },
        URL, Request
    });
    assert.equal(name, `metadata-remover:${scope}:v${directory.slice(7, -1)}`);
    for (stale of [scope, scope + 'index.html']) {
        await assert.rejects(install(), /different builds/);
        assert.equal(activated, 0);
    }
    stale = null;
    await install();
    assert.equal(activated, 1);
});

test('a newer online page cannot replace the working offline page during a partial update', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');
    const url = 'https://example.test/metadata-remover/';
    const cached = new Map([[url, new Response('installed')]]);
    const caches = mockServiceWorkerCaches(cached);
    const networkFirst = loadNetworkFirst(sw, { caches, fetch: async () => new Response('new') });
    const pending = [];
    const response = await networkFirst({ url }, url, { waitUntil: p => pending.push(p) });
    await Promise.all(pending);
    assert.equal(await response.text(), 'new');
    assert.equal(caches.puts.length, 0);
    assert.equal(await cached.get(url).text(), 'installed');
});

test('installation refreshes all Pages assets before activating an offline update', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');
    const scope = 'https://example.test/metadata-remover/';
    const expected = serviceWorkerAssets(sw).map(path => new URL(path, scope).href);
    let install;
    let skipRequests = 0;
    let allowFetch = false;
    const cache = {
        async addAll(requests) {
            assert.deepEqual(Array.from(requests, r => r.url), expected);
            for (const request of requests) {
                assert.ok(request instanceof Request);
                assert.equal(request.cache, 'reload', request.url);
            }
            if (!allowFetch) throw new Error('Incomplete download');
        }
    };
    runInNewContext(sw, {
        self: {
            registration: { scope },
            addEventListener(type, listener) {
                if (type === 'install') install = listener;
            },
            skipWaiting() { skipRequests++; }
        },
        caches: { open: async () => cache },
        Request,
        URL
    });
    const update = () => {
        let pending;
        install({ waitUntil(promise) { pending = promise; } });
        assert.ok(pending);
        return pending;
    };
    await assert.rejects(update(), /Incomplete download/);
    assert.equal(skipRequests, 0);
    allowFetch = true;
    await update();
    assert.equal(skipRequests, 1);
});

test('activation removes only our obsolete caches on a shared Pages origin', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');
    const scope = 'https://example.test/metadata-remover/';
    const { current, remove } = runInNewContext(sw + '\n({current: CACHE_NAME, remove: removeOldAppCaches})', {
        self: { registration: { scope }, addEventListener() {} },
        caches: {
            async keys() { return [...keys]; },
            async open(key) {
                return { match: async (url) => key === 'metadata-remover-v29' && url === scope + 'index.html' };
            },
            async delete(key) { return keys.delete(key); }
        },
        URL
    });
    const keep = [current, 'other-v1', 'metadata-remover-vacation', 'metadata-remover-v8',
        'metadata-remover:https://example.test/other/:v1'];
    const keys = new Set([...keep, 'metadata-remover-v29', `metadata-remover:${scope}:v1`,
        `metadata-remover:${scope}:vf00d709d24bbe810`]);
    await remove();
    assert.deepEqual([...keys], keep);
});

test('service worker falls back to cache for non-OK navigation responses', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');
    const request = { url: 'https://example.test/metadata-remover/' };
    const cachedBody = 'cached app shell';
    const caches = mockServiceWorkerCaches(new Map([
        [request.url, new Response(cachedBody, { status: 200 })]
    ]));
    const networkFirst = loadNetworkFirst(sw, {
        caches,
        fetch: async () => new Response('server error', { status: 500 })
    });
    const waitUntilPromises = [];

    const response = await networkFirst(request, null, {
        waitUntil(promise) {
            waitUntilPromises.push(promise);
        }
    });

    assert.equal(response.status, 200);
    assert.equal(await response.text(), cachedBody);
    assert.equal(caches.puts.length, 0);
    assert.equal(waitUntilPromises.length, 1);
    await Promise.all(waitUntilPromises);
});

test('service worker does not hide non-OK critical asset deploy responses behind stale cache', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');

    for (const path of ['js/app.js', 'wasm/metadata_remover_bg.wasm', 'css/style.css']) {
        const request = { url: `https://example.test/metadata-remover/${path}` };
        const caches = mockServiceWorkerCaches(new Map([
            [request.url, new Response(`stale ${path}`, { status: 200 })]
        ]));
        const scopedNetworkFirst = loadNetworkFirst(sw, {
            caches,
            fetch: async () => new Response(`server error for ${path}`, { status: 500 })
        });

        const response = await scopedNetworkFirst(request, null, null, { fallbackOnNonOk: false });

        assert.equal(response.status, 500);
        assert.equal(await response.text(), `server error for ${path}`);
        assert.equal(caches.puts.length, 0);
    }
});

test('service worker keeps original non-OK response when no cache fallback exists', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');
    const request = { url: 'https://example.test/metadata-remover/missing.js' };
    const caches = mockServiceWorkerCaches(new Map());
    const networkFirst = loadNetworkFirst(sw, {
        caches,
        fetch: async () => new Response('missing', { status: 404 })
    });

    const response = await networkFirst(request, null);

    assert.equal(response.status, 404);
    assert.equal(await response.text(), 'missing');
    assert.equal(caches.puts.length, 0);
});

test('service worker precache assets exist in the web build source', async () => {
    const sw = await readFile(new URL('../web/sw.js', import.meta.url), 'utf8');
    const assets = serviceWorkerAssets(sw);

    assert.ok(assets.includes('icon-192.png'));
    assert.ok(assets.includes('icon-512.png'));

    for (const asset of assets) {
        if (asset === '.') continue;
        await access(new URL(`../web/${asset}`, import.meta.url), constants.F_OK);
    }
});

test('manifest and social image assets exist', async () => {
    const [html, manifestText] = await Promise.all([
        readFile(new URL('../web/index.html', import.meta.url), 'utf8'),
        readFile(new URL('../web/manifest.webmanifest', import.meta.url), 'utf8')
    ]);
    const manifest = JSON.parse(manifestText);
    const localOgImage = html.match(/<meta property="og:image" content="https:\/\/ianonymous3000\.github\.io\/metadata-remover\/([^"]+)">/);

    assert.ok(localOgImage, 'index.html should point og:image at a local Pages asset');
    await access(new URL(`../web/${localOgImage[1]}`, import.meta.url), constants.F_OK);

    for (const icon of manifest.icons) {
        await access(new URL(`../web/${icon.src}`, import.meta.url), constants.F_OK);
    }
});

function escapeRegExp(value) {
    return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function serviceWorkerAssets(sw) {
    const assetBlock = sw.match(/const ASSETS = \[([\s\S]*?)\];/);
    assert.ok(assetBlock, 'sw.js should declare a precache asset list');
    return [...assetBlock[1].matchAll(/'([^']+)'/g)].map((match) => match[1]);
}

function loadNetworkFirst(sw, { caches, fetch }) {
    return runInNewContext(`${sw}\nnetworkFirst;`, {
        caches,
        fetch,
        location: { origin: 'https://example.test' },
        self: {
            registration: { scope: 'https://example.test/metadata-remover/' },
            clients: { claim: () => Promise.resolve() },
            addEventListener() {},
            skipWaiting: () => Promise.resolve()
        },
        URL,
        Response
    });
}

function mockServiceWorkerCaches(entries) {
    const puts = [];
    return {
        puts,
        async open() {
            return {
                async match(request) {
                    return entries.get(cacheKey(request));
                },
                async put(request, response) {
                    puts.push({ request, response });
                    entries.set(cacheKey(request), response.clone());
                }
            };
        },
        async keys() {
            return [];
        },
        async delete() {
            return true;
        }
    };
}

function cacheKey(request) {
    return typeof request === 'string' ? request : request.url;
}
