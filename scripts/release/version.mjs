#!/usr/bin/env node
// version.mjs — the single source of truth for the release version.
//
// Bumps the version consistently across EVERY artifact so `devtype --version`, the
// npm packages, and the VS Code extension never drift:
//   - compiler/Cargo.toml           [workspace.package] version  (→ CARGO_PKG_VERSION → `devtype --version`)
//   - compiler/Cargo.lock           the workspace crates' pinned versions
//   - npm/devtype/package.json      version + the @devtype/* optionalDependencies pins
//   - npm/platform-template/package.json  version (the gen script overrides per-build, kept in sync anyway)
//   - editors/vscode-devtype/package.json     version
//
// Refuses to run on a dirty git tree so a bump is always a single, reviewable
// commit.
//
// Usage:
//   node scripts/release/version.mjs <x.y.z>     bump to an exact version
//   node scripts/release/version.mjs --print     print the current version and exit
//   node scripts/release/version.mjs <ver> --allow-dirty   (escape hatch, e.g. local-pack)

import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, '..', '..');

const CARGO_TOML = join(REPO_ROOT, 'compiler', 'Cargo.toml');
const CARGO_LOCK = join(REPO_ROOT, 'compiler', 'Cargo.lock');
const MAIN_PKG = join(REPO_ROOT, 'npm', 'devtype', 'package.json');
const PLATFORM_TEMPLATE = join(REPO_ROOT, 'npm', 'platform-template', 'package.json');
const EXTENSION_PKG = join(REPO_ROOT, 'editors', 'vscode-devtype', 'package.json');

// The workspace crates whose Cargo.lock version pins move with the bump.
const WORKSPACE_CRATES = [
  'devtype_base',
  'devtype_syntax',
  'devtype_types',
  'devtype_check',
  'devtype_ffi',
  'devtype_codegen',
  'devtype_bundle',
  'devtype_cli',
  'devtype_playground',
];

const SEMVER = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

function readCurrentVersion() {
  const toml = readFileSync(CARGO_TOML, 'utf8');
  const m = toml.match(/\[workspace\.package\][\s\S]*?\nversion\s*=\s*"([^"]+)"/);
  return m ? m[1] : null;
}

function assertCleanTree() {
  let status;
  try {
    status = execFileSync('git', ['status', '--porcelain'], {
      cwd: REPO_ROOT,
      encoding: 'utf8',
    });
  } catch (e) {
    throw new Error(`could not run git: ${e.message}`);
  }
  if (status.trim() !== '') {
    throw new Error(
      'refusing to bump the version: the git tree is dirty.\n' +
        'Commit or stash your changes first (or pass --allow-dirty for a local dry run).\n\n' +
        status
    );
  }
}

// Set the FIRST `version = "..."` under [workspace.package] in Cargo.toml.
function bumpCargoToml(version) {
  const src = readFileSync(CARGO_TOML, 'utf8');
  const out = src.replace(
    /(\[workspace\.package\][\s\S]*?\nversion\s*=\s*")[^"]+(")/,
    `$1${version}$2`
  );
  if (out === src) throw new Error('failed to update [workspace.package] version in Cargo.toml');
  writeFileSync(CARGO_TOML, out);
}

// Update the version pin for each workspace crate stanza in Cargo.lock.
function bumpCargoLock(version) {
  let src = readFileSync(CARGO_LOCK, 'utf8');
  for (const crate of WORKSPACE_CRATES) {
    const re = new RegExp(`(name = "${crate}"\\nversion = ")[^"]+(")`);
    src = src.replace(re, `$1${version}$2`);
  }
  writeFileSync(CARGO_LOCK, src);
}

function bumpJson(path, mutate) {
  const obj = JSON.parse(readFileSync(path, 'utf8'));
  mutate(obj);
  writeFileSync(path, JSON.stringify(obj, null, 2) + '\n');
}

function bump(version) {
  bumpCargoToml(version);
  bumpCargoLock(version);

  bumpJson(MAIN_PKG, (pkg) => {
    pkg.version = version;
    if (pkg.optionalDependencies) {
      for (const dep of Object.keys(pkg.optionalDependencies)) {
        if (dep.startsWith('@devtype/')) pkg.optionalDependencies[dep] = version;
      }
    }
  });

  bumpJson(PLATFORM_TEMPLATE, (pkg) => {
    pkg.version = version;
  });

  bumpJson(EXTENSION_PKG, (pkg) => {
    pkg.version = version;
  });
}

function main() {
  const argv = process.argv.slice(2);

  if (argv.includes('--print')) {
    process.stdout.write((readCurrentVersion() || 'unknown') + '\n');
    return;
  }

  const allowDirty = argv.includes('--allow-dirty');
  const version = argv.find((a) => !a.startsWith('--'));

  if (!version) {
    process.stderr.write(
      'usage: node scripts/release/version.mjs <x.y.z> [--allow-dirty]\n' +
        '       node scripts/release/version.mjs --print\n'
    );
    process.exit(2);
  }
  if (!SEMVER.test(version)) {
    process.stderr.write(`error: \`${version}\` is not a valid semver version\n`);
    process.exit(2);
  }

  if (!allowDirty) assertCleanTree();

  bump(version);
  process.stdout.write(
    `bumped to ${version}:\n` +
      `  compiler/Cargo.toml, compiler/Cargo.lock\n` +
      `  npm/devtype/package.json (+ @devtype/* pins)\n` +
      `  npm/platform-template/package.json\n` +
      `  editors/vscode-devtype/package.json\n`
  );
}

main();
