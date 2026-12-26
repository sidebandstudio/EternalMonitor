// Prepare a local, static site directory. This does not publish it.
import {copyFileSync, mkdirSync, readFileSync, writeFileSync, existsSync} from 'node:fs';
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
for (const name of ['index.html','viewer.css','input.js','viewer.webmanifest','words.js']) {
  if (existsSync(join(page,name))) copy(join(page,name), name);
}
copy(join(here, 'door.js'), 'door.js');
copy(join(assets, 'icon.png'), 'icon.png');
copy(join(assets, 'fonts/Geist-Regular.woff2'), 'regular.woff2');
copy(join(assets, 'fonts/Geist-SemiBold.woff2'), 'semibold.woff2');

let connection = readFileSync(join(page,'connection.js'), 'utf8');
let viewer = readFileSync(join(page,'viewer.js'), 'utf8');
// The original test page. The newer viewer imports the same adapter itself.
if (connection.includes("const response = await fetch('/offer'") && !connection.includes('function exchange(')) {
  connection = "import {exchange, invitation} from './door.js';\nconst scan = invitation();\n" + connection
    .replace('const OFFER_LIMIT = 10000;', 'const OFFER_LIMIT = 30000;')
    .replace('this.session.onopen =', 'let greeting; this.session.onopen =')
    .replace('JSON.stringify(login)', 'JSON.stringify(greeting)')
    .replace(/const response = await fetch\('\/offer',[\s\S]*?const answer = await response.json\(\);/,
      'const {answer, login: accepted} = await exchange(peer.localDescription.sdp, {...login, room: scan.room, pass}, this.offer.signal); greeting = accepted;')
    .replace("console.error(error);\n      this.end('offline');", "this.end(typeof error.code === 'string' ? error.code : 'offline');");
  connection += '\nexport {scan};\n';
  viewer = viewer.replace("import {Connection}", "import {Connection, scan}")
    .replace('eternal-monitor.browser.v2', 'eternal-monitor.browser.hosted.v1')
    .replace('function save(pairing)', "if (scan.room) saved = undefined; if (scan.code) $('code').value = scan.code;\nfunction save(pairing)");
}
if (!connection.includes("from './door.js'") || connection.includes('/offer') || connection.includes('JSON.stringify(login)'))
  throw new Error('The viewer must import the hosted connection adapter.');
writeFileSync(join(output,'connection.js'), connection);
writeFileSync(join(output,'viewer.js'), viewer);
