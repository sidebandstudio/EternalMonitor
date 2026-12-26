// Prepare a local, static site directory. This does not publish it.
import {copyFileSync, mkdirSync, readFileSync} from 'node:fs';
import {join, resolve} from 'node:path';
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
