#!/usr/bin/env node
// local-pack.mjs — the LOCAL DRY RUN and verification gate for the npm release.
//
// Reproduces the CI publish pipeline end-to-end, offline, for the HOST platform
// only:
//   1. cargo build --release -p devtype_cli          (the native compiler)
//   2. copy compiler/std/ into the main package  (the shipped std library)
//   3. stamp the host @devtype/<key> platform package + copy the binary in
//   4. `npm pack` both the platform package and the main `devtype` package
//   5. install BOTH tarballs into a throwaway temp project
//   6. scaffold a hello project (hello.dt + devtype.json with NO `Std` alias)
//   7. run the packed CLI: `npx devtype check`, `npx devtype build`
//   8. run the emitted dist under node and assert it prints the expected line
//
// This must PASS on a developer machine before tagging a release. Any failing
// step aborts with a non-zero exit code.

import {
  mkdtempSync,
  mkdirSync,
  writeFileSync,
  readFileSync,
  rmSync,
  cpSync,
  readdirSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { genPlatformPackage, PLATFORMS } from './gen-platform-pkgs.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, '..', '..');
const EXPECTED_LINE = 'Hello from DevType!';

function log(msg) {
  process.stdout.write(`\x1b[36m▸ ${msg}\x1b[0m\n`);
}

// Run a command, echoing it first (transcript), streaming its output.
function run(cmd, args, opts = {}) {
  process.stdout.write(`\x1b[2m$ ${cmd} ${args.join(' ')}\x1b[0m\n`);
  return execFileSync(cmd, args, { stdio: 'inherit', ...opts });
}

function runCapture(cmd, args, opts = {}) {
  process.stdout.write(`\x1b[2m$ ${cmd} ${args.join(' ')}\x1b[0m\n`);
  return execFileSync(cmd, args, { encoding: 'utf8', ...opts });
}

// Determine the host platform key (matches gen-platform-pkgs.mjs / the wrapper).
function hostPlatformKey() {
  const { platform, arch } = process;
  if (platform === 'linux') {
    // Best-effort libc probe; good enough for a host-only dry run.
    let musl = false;
    try {
      const header = process.report.getReport().header || {};
      musl = !header.glibcVersionRuntime;
    } catch (_e) {
      /* assume glibc */
    }
    return `linux-${arch}-${musl ? 'musl' : 'gnu'}`;
  }
  return `${platform}-${arch}`;
}

function currentVersion() {
  const toml = readFileSync(join(REPO_ROOT, 'compiler', 'Cargo.toml'), 'utf8');
  const m = toml.match(/\[workspace\.package\][\s\S]*?\nversion\s*=\s*"([^"]+)"/);
  if (!m) throw new Error('could not read workspace version from Cargo.toml');
  return m[1];
}

function main() {
  const platform = hostPlatformKey();
  const meta = PLATFORMS[platform];
  if (!meta) {
    throw new Error(`host platform \`${platform}\` is not in the published matrix; cannot dry-run`);
  }
  const version = currentVersion();
  log(`host platform: ${platform}  |  version: ${version}`);

  const stage = mkdtempSync(join(tmpdir(), 'devtype-localpack-'));
  const distRoot = join(stage, 'dist'); // where platform pkg is stamped
  const tarballDir = join(stage, 'tarballs');
  const proj = join(stage, 'consumer'); // the throwaway install target
  mkdirSync(tarballDir, { recursive: true });
  mkdirSync(proj, { recursive: true });

  // 1. Build the native compiler.
  log('step 1/8 — cargo build --release -p devtype_cli');
  run('cargo', ['build', '--release', '-p', 'devtype_cli'], { cwd: join(REPO_ROOT, 'compiler') });
  const binName = meta.binName;
  const builtBin = join(REPO_ROOT, 'compiler', 'target', 'release', binName);

  // 2. Copy the std library into the main package.
  log('step 2/8 — copy compiler/std → npm/devtype/std');
  const mainPkgDir = join(REPO_ROOT, 'npm', 'devtype');
  const stdDest = join(mainPkgDir, 'std');
  rmSync(stdDest, { recursive: true, force: true });
  cpSync(join(REPO_ROOT, 'compiler', 'std'), stdDest, { recursive: true });

  // 3. Stamp the host platform package + copy the binary.
  log(`step 3/8 — stamp @devtype/${platform}`);
  const platformPkgDir = genPlatformPackage({
    platform,
    version,
    binary: builtBin,
    outDir: distRoot,
  });

  // 4. npm pack both packages.
  log('step 4/8 — npm pack (platform + main)');
  const packPlatform = runCapture(
    'npm',
    ['pack', '--silent', '--pack-destination', tarballDir, platformPkgDir],
    { cwd: REPO_ROOT }
  ).trim();
  const packMain = runCapture(
    'npm',
    ['pack', '--silent', '--pack-destination', tarballDir, mainPkgDir],
    { cwd: REPO_ROOT }
  ).trim();
  const platformTarball = join(tarballDir, packPlatform.split('\n').pop());
  const mainTarball = join(tarballDir, packMain.split('\n').pop());

  // Inspect the tarball file lists (sanity: std present, no target/, no tests).
  log('   tarball contents (main):');
  const mainList = runCapture('tar', ['-tzf', mainTarball]);
  process.stdout.write(
    mainList
      .split('\n')
      .filter(Boolean)
      .map((l) => `     ${l}`)
      .join('\n') + '\n'
  );
  assertTarballSane(mainList);
  log('   tarball contents (platform):');
  const platformList = runCapture('tar', ['-tzf', platformTarball]);
  process.stdout.write(
    platformList
      .split('\n')
      .filter(Boolean)
      .map((l) => `     ${l}`)
      .join('\n') + '\n'
  );

  // 5. Install both tarballs into a throwaway project.
  log('step 5/8 — install tarballs into a temp project');
  writeFileSync(
    join(proj, 'package.json'),
    JSON.stringify({ name: 'devtype-consumer', version: '1.0.0', private: true }, null, 2) + '\n'
  );
  // Install the platform tarball first, then the main package. --no-audit /
  // --no-fund keep it quiet; the local tarballs need no registry.
  run(
    'npm',
    [
      'install',
      '--no-audit',
      '--no-fund',
      '--no-package-lock',
      '--save-dev',
      platformTarball,
      mainTarball,
    ],
    { cwd: proj }
  );

  // 6. Scaffold a hello project with a MINIMAL devtype.json (no `Std` alias).
  log('step 6/8 — scaffold hello project (devtype.json has NO Std alias)');
  const app = join(proj, 'app');
  mkdirSync(join(app, 'src'), { recursive: true });
  writeFileSync(
    join(app, 'devtype.json'),
    JSON.stringify(
      {
        version: 1,
        target: 'esm',
        outDir: 'dist',
        entries: { main: { module: 'App.Main' } },
        aliases: { App: './src' },
      },
      null,
      2
    ) + '\n'
  );
  writeFileSync(
    join(app, 'src', 'Main.dt'),
    [
      'module App.Main',
      '',
      'import Std.Console (println)',
      '',
      'export function main() -> Effect<Unit> {',
      `  println("${EXPECTED_LINE}")`,
      '}',
      '',
    ].join('\n')
  );

  // 7. Run the packed CLI.
  log('step 7/8 — npx devtype check && npx devtype build');
  run('npx', ['--no-install', 'devtype', 'check', 'app'], { cwd: proj });
  run('npx', ['--no-install', 'devtype', 'build', 'app'], { cwd: proj });

  // 8. Run the emitted dist under node; assert the output.
  log('step 8/8 — run the emitted dist under node');
  const runner = [
    'import fs from "node:fs";',
    'const m = JSON.parse(fs.readFileSync(new URL("./manifest.json", import.meta.url)));',
    'const entry = m.chunks[m.entries.main].file;',
    'const mod = await import("./" + entry);',
    'mod.main()();',
  ].join('\n');
  const distDir = join(app, 'dist');
  const output = runCapture('node', ['--input-type=module', '-e', runner], { cwd: distDir }).trim();
  process.stdout.write(`   program output: ${JSON.stringify(output)}\n`);

  if (output !== EXPECTED_LINE) {
    throw new Error(`assertion failed: expected ${JSON.stringify(EXPECTED_LINE)}, got ${JSON.stringify(output)}`);
  }

  log('\x1b[32mPASS\x1b[0m — packed CLI checked, built, and ran the hello project end-to-end.');
  process.stdout.write(`\nStaging dir (left for inspection): ${stage}\n`);
}

function assertTarballSane(fileList) {
  const files = fileList.split('\n').filter(Boolean);
  const hasStd = files.some((f) => /\/std\/.*\.dt$/.test(f));
  const hasFfi = files.some((f) => /\/std\/.*\.ffi\.js$/.test(f));
  const hasBin = files.some((f) => /\/bin\/devtype\.js$/.test(f));
  const badTarget = files.some((f) => /\/target\//.test(f));
  const badTests = files.some((f) => /\/tests?\//.test(f));
  const problems = [];
  if (!hasStd) problems.push('missing std/*.dt files');
  if (!hasFfi) problems.push('missing std/*.ffi.js companions');
  if (!hasBin) problems.push('missing bin/devtype.js');
  if (badTarget) problems.push('unexpectedly contains target/');
  if (badTests) problems.push('unexpectedly contains tests/');
  if (problems.length) {
    throw new Error('main tarball failed sanity check: ' + problems.join('; '));
  }
}

try {
  main();
} catch (e) {
  process.stderr.write(`\x1b[31mlocal-pack FAILED:\x1b[0m ${e.message}\n`);
  process.exit(1);
}
