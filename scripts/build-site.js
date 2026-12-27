import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';

// The first page after a deployment can still be controlled by the old
// service worker. Give the whole module graph (including WASM) a fresh URL,
// even if just one of its files changed. Relative imports stay intact.
const files = [
    'index.html', 'sw.js', 'manifest.webmanifest', 'icon.svg', 'icon-192.png', 'icon-512.png',
    'css/style.css',
    ...readdirSync('web/js').filter(name => name.endsWith('.js')).sort().map(name => `js/${name}`),
    'wasm/metadata_remover.js', 'wasm/metadata_remover_bg.wasm'
];
const source = new Map(files.map(path => [path, readFileSync(`web/${path}`)]));
const hash = createHash('sha256');
for (const [path, bytes] of source) {
    hash.update(`${path}\0${bytes.length}\0`).update(bytes);
}
const build = hash.digest('hex').slice(0, 16);
const directory = `assets-${build}/`;

function replaceOnce(text, target, replacement) {
    if (text.split(target).length !== 2) throw new Error(`Expected exactly one ${target}`);
    return text.replace(target, replacement);
}

let html = source.get('index.html').toString();
for (const path of ['css/style.css', 'js/app.js']) {
    html = replaceOnce(html, `"${path}"`, `"${directory}${path}"`);
}
source.set('index.html', html);
source.set('sw.js', replaceOnce(source.get('sw.js').toString(),
    "const BUILD = '';", `const BUILD = '${build}';`));

for (const [path, bytes] of source) {
    const file = `dist/${path.includes('/') ? directory : ''}${path}`;
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, bytes);
}
