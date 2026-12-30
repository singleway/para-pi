#!/usr/bin/env node
// Fork naming invariants for the ParaPi fork of pi-rust/rpi-work.
// Rules and rationale: docs/fork-naming.md.
//
// Run after every upstream merge:
//   node tools/review/check-fork-naming.cjs          # report leaks, fail on broken invariants
//   node tools/review/check-fork-naming.cjs --strict # also fail on unapproved brand leaks
//
// Hard invariants (must hold):
//   - no RPI_WORK* environment variables or rpi_work identifiers in code
//   - no pi-rust/rpi-work self-repository URLs in code
//   - plugin slot owner, data directory and CDN prefix keep their fork values
//   - the CLI binary source file is named para-pi.rs
// Leak scan (report-only unless --strict):
//   - old-brand tokens outside the ALLOW whitelist below. When upstream adds
//     new official-identity usages, add the token to ALLOW after checking
//     docs/fork-naming.md section 2.
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const strict = process.argv.includes('--strict');

const SKIP_DIRS = new Set([
  '.git', 'target', 'vendor', 'node_modules', 'dist', 'build', '.dart_tool', 'docs',
]);
const SCAN_EXT = new Set([
  '.rs', '.mjs', '.cjs', '.js', '.ts', '.mts', '.dart', '.kt', '.py',
  '.sh', '.ps1', '.toml', '.json', '.yml', '.yaml', '.html', '.gradle', '.plist',
]);
const SKIP_FILE = (name) =>
  name.endsWith('.md') || name.endsWith('.lock') || name === 'package-lock.json';

// Official-identity tokens that must NOT be renamed (docs/fork-naming.md,
// sections 1-2). Sorted longest-first at runtime so sub-tokens do not
// double-report.
const ALLOW = [
  'com.pirust.rpiwork.transcript-cache.v1',
  'com.pirust.rpiwork.node-resume',
  'x-rpi-workspace-version',
  'pirust.workrpi.plugin-bearer.v1',
  'WorkrPi-rpi-agent-flow.app',
  'RPI-Work-Android-Updater',
  'rpi-worktree-review',
  'rpi-work-qr-keystream',
  'rpi-work-qr-mac',
  'rpi-work-extension-demo',
  'rpi-work-development-tools',
  'rpi-work-host-supervisor',
  'rpi-work-node-auth',
  'rpi-work-plugin-catalog',
  'workrpi-update.json',
  'workrpi-icons.json',
  'workrpi_easytier_credentials',
  'workrpi-device-v1',
  'workrpi-invitation',
  'workrpi-resource',
  'workrpi-layout-home',
  'workrpi-host',
  'workrpi.host',
  'workrpi/v1/data/',
  'workrpi/v1',
  'workrpi/',
  'workrpi-',
  'rpi-work-qr',
  'rpi-work-theme',
  'rpi-work-entry',
  'rpi-work-base',
  'rpi-work-developer',
  'rpi-work-updater',
  'rpi-work/", env!',
  'rpi-workflow',
  'rpi-work-host',
  'rpi-work/{}',
  '.rpi-work-',
  'rpi-work-{}',
  'rpi_hosts',
  'rpi-host-',
  'author: "RPI Work"',
  "matcher = 'workrpi'",
  'custom-workrpi',
  'RPI Work.app',
  'RPI Work base',
  'commit from RPI Work',
  'in RPI Work.',
  'RPI Work shipped',
  'RPI Work resource developer',
  'rpi-host',
];
ALLOW.sort((a, b) => b.length - a.length);

// Files where bare brand words stay official on purpose.
const FILE_ALLOW = {
  // release-subject regex parses git history; all three names must remain.
  'scripts/ci/daily-release.py': [/workrpi/i, /rpi\s+work/i],
  // test fixtures instantiate the historical archive prefix rpi-work-{version}-{target}.
  'crates/update/work-update/src/native.rs': [/rpi-work-\d/i],
  // Portal catalog tags use the official wire value "workrpi"; the UI labels it ParaPi.
  'apps/work-desktop/src/resource_portal.rs': [/["']workrpi["']/i],
};

// Inert design prototypes are developer artifacts; brand wording and their
// own tool env vars (RPI_WORKBENCH_*) stay official.
const ALLOW_DIR = 'design';
const SELF = path.join(root, 'tools', 'review', 'check-fork-naming.cjs');

const OLD_BRAND = [/workrpi/i, /rpi[-_ ]work/i, /pirust/i];

function walk(dir, out) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) walk(full, out);
    } else if (SCAN_EXT.has(path.extname(entry.name)) && !SKIP_FILE(entry.name)) {
      out.push(full);
    }
  }
  return out;
}

const files = walk(root, []).filter(
  (file) => path.relative(root, file).split(path.sep)[0] !== ALLOW_DIR);
const rel = (file) => path.relative(root, file);

// --- hard invariants -------------------------------------------------------
const violations = [];
function requireText(file, needle, why) {
  const full = path.join(root, file);
  if (!fs.existsSync(full) || !fs.readFileSync(full, 'utf8').includes(needle)) {
    violations.push(`${file}: missing ${JSON.stringify(needle)} (${why})`);
  }
}

for (const file of files) {
  if (file === SELF) continue;
  const text = fs.readFileSync(file, 'utf8');
  const name = rel(file);
  for (const match of text.matchAll(/\bRPI_WORK[A-Z0-9_]*/g)) {
    violations.push(`${name}: RPI_WORK env var leaked back: ${match[0]}`);
  }
  for (const match of text.matchAll(/\brpi_work\w*/gi)) {
    violations.push(`${name}: rpi_work identifier leaked back: ${match[0]}`);
  }
  for (const match of text.matchAll(/pi-rust\/rpi-work(?![\w-])/g)) {
    violations.push(`${name}: self-repo URL must be singleway/para-pi: ${match[0]}`);
  }
}
requireText(
  'crates/foundation/work-plugin-api/src/slots.rs',
  'HOST_SLOT_OWNER: &str = "workrpi.host"',
  'official plugins filter slot contributions by this owner');
requireText(
  'crates/foundation/work-downloads/src/storage.rs',
  '.rpi/parapi',
  'fork data directory');
requireText(
  'crates/update/work-update/src/native/gpui.rs',
  '"para-pi", "releases"',
  'fork CDN prefix');
if (!fs.existsSync(path.join(root, 'apps/work-cli/src/para-pi.rs'))) {
  violations.push('apps/work-cli/src/para-pi.rs: CLI binary source missing');
}

// --- leak scan -------------------------------------------------------------
const allowRe = new RegExp(ALLOW.map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'gi');
const leaks = [];
for (const file of files) {
  if (file === SELF) continue;
  const name = rel(file);
  const text = fs.readFileSync(file, 'utf8');
  const fileAllow = (FILE_ALLOW[name] || []).map((re) => re.source);
  text.split('\n').forEach((line, index) => {
    let stripped = line.replace(allowRe, '');
    for (const source of fileAllow) {
      stripped = stripped.replace(new RegExp(source, 'gi'), '');
    }
    for (const pattern of OLD_BRAND) {
      if (pattern.test(stripped)) {
        leaks.push(`${name}:${index + 1}: ${line.trim().slice(0, 120)}`);
        break;
      }
    }
  });
}

// --- report ----------------------------------------------------------------
console.log(`Scanned ${files.length} code files (docs, *.md and lockfiles skipped).`);
if (violations.length > 0) {
  console.log(`\nFAIL invariant violations (${violations.length}):`);
  for (const item of violations.slice(0, 40)) console.log(`  ${item}`);
} else {
  console.log('PASS invariants: no RPI_WORK/rpi_work/pi-rust/rpi-work leaks; slot owner, data dir, CDN prefix and CLI source intact.');
}
if (leaks.length > 0) {
  console.log(`\nBrand-leak candidates (${leaks.length}) — review against docs/fork-naming.md:`);
  for (const item of leaks.slice(0, 40)) console.log(`  ${item}`);
  if (leaks.length > 40) console.log(`  ... and ${leaks.length - 40} more`);
} else {
  console.log('PASS leak scan: no old-brand tokens outside the whitelist.');
}

if (violations.length > 0 || (strict && leaks.length > 0)) process.exit(1);