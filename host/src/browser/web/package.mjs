// Prepare a local, static site directory. This does not publish it.
import {copyFileSync, mkdirSync, readFileSync, readdirSync, writeFileSync} from 'node:fs';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {execFileSync} from 'node:child_process';

const here = fileURLToPath(new URL('.', import.meta.url));
const page = join(here, '../page');
const assets = join(here, '../../../../docs/assets');
const output = resolve(process.argv[2] || 'target/browser-site');
const cmd = (program, args) => execFileSync(program, args, {cwd:here, stdio:'inherit'});
const target = resolve(process.env.CARGO_TARGET_DIR || join(here, 'target'));
cmd('cargo', ['build', '--target-dir', target, '--locked', '--target', 'wasm32-unknown-unknown', '--release']);
mkdirSync(output, {recursive:true});
cmd('wasm-bindgen', ['--target', 'web', '--no-typescript', '--out-dir', output, '--out-name', 'pairing',
  join(target, 'wasm32-unknown-unknown/release/eternal_browser_page.wasm')]);

const copy = (source, name) => copyFileSync(source, join(output, name));
// The hosted page and the local harness use the same modules. Only the
// adapter differs. A partial page must fail here, before anyone opens it.
const connection = readFileSync(join(page, 'connection.js'), 'utf8');
if (!connection.includes("from './door.js'") || connection.includes('/offer') || connection.includes('JSON.stringify(login)'))
  throw new Error('The viewer must import the hosted connection adapter.');
for (const name of ['index.html', 'viewer.css', 'input.js', 'viewer.webmanifest', 'words.js', 'connection.js', 'viewer.js']) {
  copy(join(page, name), name);
}
copy(join(here, 'door.js'), 'door.js');
copy(join(assets, 'icon.png'), 'icon.png');
copy(join(assets, 'fonts/Geist-Regular.woff2'), 'regular.woff2');
copy(join(assets, 'fonts/Geist-SemiBold.woff2'), 'semibold.woff2');
copy(join(assets, 'fonts/OFL.txt'), 'OFL.txt');

const html = readFileSync(join(output, 'index.html'), 'utf8');
const policy = html.match(/http-equiv="Content-Security-Policy" content="([^"]+)"/)?.[1];
if (!policy) throw new Error('Missing viewer content policy');
writeFileSync(join(output, '_headers'), `/*
  Content-Security-Policy: ${policy}; frame-ancestors 'none'
  X-Content-Type-Options: nosniff
  Referrer-Policy: no-referrer
  Strict-Transport-Security: max-age=31536000
/pairing_bg.wasm
  Content-Type: application/wasm
`);

// Follow normal dependencies for this target, omitting build tools and
// procedural macros. Share the text when several packages use the same one.
const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--locked', '--format-version', '1',
  '--filter-platform', 'wasm32-unknown-unknown'], {cwd:here, maxBuffer:16 * 1024 * 1024}));
const packages = new Map(metadata.packages.map(pkg => [pkg.id, pkg]));
const nodes = new Map(metadata.resolve.nodes.map(node => [node.id, node]));
const linked = new Set([metadata.resolve.root]);
for (const id of linked) {
  for (const dep of nodes.get(id).deps) {
    if (dep.dep_kinds.some(k => k.kind === null) &&
        !packages.get(dep.pkg).targets.some(t => t.kind.includes('proc-macro'))) linked.add(dep.pkg);
  }
}
const texts = new Map(), names = ['Rust standard library (MIT OR Apache-2.0)'];
for (const id of [...linked].sort()) {
  const pkg = packages.get(id);
  if (!pkg.source) continue;
  const name = pkg.name + ' ' + pkg.version;
  names.push(name + ' (' + (pkg.license || 'see below') + ')');
  const dir = dirname(pkg.manifest_path);
  const files = new Set(readdirSync(dir, {recursive:true, withFileTypes:true})
    .filter(file => file.isFile() && /^(licen[cs]e|copying|copyright|notice)\b/i.test(file.name))
    .map(file => join(file.parentPath, file.name)));
  if (pkg.license_file) files.add(resolve(dir, pkg.license_file));
  for (const file of [...files].sort()) {
    const text = readFileSync(file, 'utf8').trim();
    if (!texts.has(text)) texts.set(text, new Set());
    texts.get(text).add(name);
  }
}
const sections = ['EternalMonitor viewer', readFileSync(join(here, '../../../../LICENSE'), 'utf8').trim(),
  'Geist is distributed under the SIL Open Font License. See OFL.txt.', names.join('\n')];
for (const [text, users] of texts) sections.push([...users].join(', ') + '\n\n' + text);
writeFileSync(join(output, 'ThirdPartyNotices.txt'), sections.join('\n\n') + '\n');
