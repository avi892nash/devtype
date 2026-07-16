#!/usr/bin/env node
'use strict';

// Thin launcher for the `devtype` compiler binary.
//
// The real compiler is a native executable shipped in a per-platform
// optionalDependency (`@devtype/<platform>`), mirroring the esbuild/swc
// distribution model: npm installs only the one platform package whose `os`,
// `cpu`, and `libc` constraints match the host, and this wrapper resolves that
// package, points the compiler at the std/ library bundled in THIS package via
// DEVTYPE_STD_DIR, and exec's it with the user's arguments.

const path = require('path');
const { spawnSync } = require('child_process');

// Detect the C library on Linux (glibc vs musl). esbuild/swc use the same
// `process.report` probe: a musl runtime has no `glibcVersionRuntime`.
function isMusl() {
  if (process.platform !== 'linux') return false;
  try {
    const report = process.report.getReport();
    const header = (report && report.header) || {};
    // Present on glibc, absent on musl.
    if (header.glibcVersionRuntime) return false;
    const libs = (header.sharedObjects || []).join(' ');
    return /\bmusl\b|ld-musl-/.test(libs);
  } catch (_e) {
    // Fall back to glibc if the probe is unavailable.
    return false;
  }
}

// Compute the platform-package key: `<platform>-<arch>` plus a `-gnu`/`-musl`
// libc suffix on Linux. Matches the names minted by gen-platform-pkgs.mjs.
function platformKey() {
  const { platform, arch } = process;
  if (platform === 'linux') {
    return `linux-${arch}-${isMusl() ? 'musl' : 'gnu'}`;
  }
  return `${platform}-${arch}`;
}

// The platform packages this release publishes. Kept in sync with
// gen-platform-pkgs.mjs and the CI build matrix.
const SUPPORTED = [
  'darwin-arm64',
  'darwin-x64',
  'linux-x64-gnu',
  'linux-arm64-gnu',
  'linux-x64-musl',
  'win32-x64',
];

function binaryName() {
  return process.platform === 'win32' ? 'devtype.exe' : 'devtype';
}

// Resolve the absolute path to the native binary inside the matching platform
// package, or return null with a diagnostic if it cannot be found.
function resolveBinary() {
  const key = platformKey();
  const pkg = `@devtype/${key}`;
  const binName = binaryName();

  if (!SUPPORTED.includes(key)) {
    return {
      error:
        `devtype: unsupported platform \`${key}\` ` +
        `(node ${process.platform}/${process.arch}).\n` +
        `Supported platforms: ${SUPPORTED.join(', ')}.\n` +
        `Build from source instead: https://github.com/avi892nash/devtype#build-from-source`,
    };
  }

  try {
    // Resolve via the package.json so this works regardless of the platform
    // package's `exports` field, then join the binary alongside it.
    const pkgJson = require.resolve(`${pkg}/package.json`);
    return { binPath: path.join(path.dirname(pkgJson), binName) };
  } catch (_e) {
    return {
      error:
        `devtype: the platform package \`${pkg}\` for your system ` +
        `(${process.platform}/${process.arch}) is not installed.\n` +
        `This usually means npm skipped optionalDependencies. Reinstall with:\n` +
        `  npm install devtype\n` +
        `If the problem persists, install the platform package explicitly:\n` +
        `  npm install ${pkg}`,
    };
  }
}

function main() {
  const resolved = resolveBinary();
  if (resolved.error) {
    process.stderr.write(resolved.error + '\n');
    process.exit(1);
  }

  // Point the compiler at the std library bundled in this package, unless the
  // caller already set it. The Rust side (Config::load) uses DEVTYPE_STD_DIR as the
  // fallback when a project's devtype.json has no explicit `Std` alias.
  const env = Object.assign({}, process.env);
  if (!env.DEVTYPE_STD_DIR) {
    env.DEVTYPE_STD_DIR = path.join(__dirname, '..', 'std');
  }

  const args = process.argv.slice(2);
  const result = spawnSync(resolved.binPath, args, {
    stdio: 'inherit',
    env,
  });

  if (result.error) {
    if (result.error.code === 'ENOENT') {
      process.stderr.write(
        `devtype: binary not found at ${resolved.binPath}\n` +
          `The platform package may be corrupt; reinstall devtype.\n`
      );
    } else {
      process.stderr.write(`devtype: failed to launch compiler: ${result.error.message}\n`);
    }
    process.exit(1);
  }

  // Propagate signal-terminations as a conventional 128+signal code.
  if (result.signal) {
    process.exit(1);
  }
  process.exit(result.status == null ? 1 : result.status);
}

main();
