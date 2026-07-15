#!/usr/bin/env node
// gen-platform-pkgs.mjs — stamp a per-platform npm package (@devtype/<key>)
// from the shared template and a freshly-built compiler binary.
//
// CI runs this once per matrix job (each job builds exactly one target), but it
// can also be driven locally for the host platform (see local-pack.mjs).
//
// Usage:
//   node scripts/release/gen-platform-pkgs.mjs \
//     --platform <key> \
//     --version <x.y.z> \
//     --binary <path-to-built-devtype[.exe]> \
//     --out-dir <dir>            (default: npm/dist)
//
//   --platform  one of the SUPPORTED keys below
//   --version   the version to stamp (must match the main package)
//   --binary    path to the compiled `devtype` (or `devtype.exe`) executable
//   --out-dir   root under which <@devtype/key>/ is written

import { readFileSync, writeFileSync, mkdirSync, copyFileSync, chmodSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, '..', '..');

// The published platform matrix. `libc` is npm's platform-filter field (npm 10+)
// and is only meaningful on Linux; darwin/win32 omit it. `binName` is the file
// the wrapper resolves (`devtype.exe` on Windows).
export const PLATFORMS = {
  'darwin-arm64': { os: 'darwin', cpu: 'arm64', libc: null, binName: 'devtype' },
  'darwin-x64': { os: 'darwin', cpu: 'x64', libc: null, binName: 'devtype' },
  'linux-x64-gnu': { os: 'linux', cpu: 'x64', libc: 'glibc', binName: 'devtype' },
  'linux-arm64-gnu': { os: 'linux', cpu: 'arm64', libc: 'glibc', binName: 'devtype' },
  'linux-x64-musl': { os: 'linux', cpu: 'x64', libc: 'musl', binName: 'devtype' },
  'win32-x64': { os: 'win32', cpu: 'x64', libc: null, binName: 'devtype.exe' },
};

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith('--')) {
      const key = a.slice(2);
      const val = argv[i + 1];
      out[key] = val;
      i++;
    }
  }
  return out;
}

// Build one platform package on disk. Returns the package directory. Exported so
// local-pack.mjs can call it in-process.
export function genPlatformPackage({ platform, version, binary, outDir }) {
  const meta = PLATFORMS[platform];
  if (!meta) {
    throw new Error(
      `unknown platform \`${platform}\`; expected one of: ${Object.keys(PLATFORMS).join(', ')}`
    );
  }
  if (!version) throw new Error('missing --version');
  if (!binary) throw new Error('missing --binary');

  const templatePath = join(REPO_ROOT, 'npm', 'platform-template', 'package.json');
  const template = JSON.parse(readFileSync(templatePath, 'utf8'));

  const pkg = {
    ...template,
    name: `@devtype/${platform}`,
    version,
    description: template.description.replace(/__PLATFORM__/g, platform),
    os: [meta.os],
    cpu: [meta.cpu],
    files: [meta.binName, 'README.md'],
  };
  if (meta.libc) pkg.libc = [meta.libc];

  const pkgDir = join(outDir, '@devtype', platform);
  mkdirSync(pkgDir, { recursive: true });

  writeFileSync(join(pkgDir, 'package.json'), JSON.stringify(pkg, null, 2) + '\n');

  // Copy the binary and make it executable (no-op semantics on Windows).
  const destBin = join(pkgDir, meta.binName);
  copyFileSync(resolve(binary), destBin);
  try {
    chmodSync(destBin, 0o755);
  } catch (_e) {
    /* chmod may be unsupported; ignore */
  }

  writeFileSync(
    join(pkgDir, 'README.md'),
    `# @devtype/${platform}\n\n` +
      `The \`devtype\` compiler binary for \`${platform}\` (${meta.os}/${meta.cpu}` +
      (meta.libc ? `/${meta.libc}` : '') +
      `).\n\n` +
      `This package is an implementation detail of [\`devtype\`](https://www.npmjs.com/package/devtype) ` +
      `and is installed automatically as an optionalDependency. Do not depend on it directly.\n`
  );

  return pkgDir;
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  const outDir = resolve(args['out-dir'] || join(REPO_ROOT, 'npm', 'dist'));
  const pkgDir = genPlatformPackage({
    platform: args.platform,
    version: args.version,
    binary: args.binary,
    outDir,
  });
  process.stdout.write(`stamped ${pkgDir}\n`);
}

// Only run when invoked directly (not when imported by local-pack.mjs).
if (resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url))) {
  main();
}
