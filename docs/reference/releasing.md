# Releasing

How the tes toolchain is published to npm, and how to cut a release. The model
mirrors esbuild/swc: a thin JS launcher package (`tes-lang`) plus one prebuilt
native binary package per platform (`@tes-lang/<platform>`).

[← back to the docs index](../index.md)

## What gets published

| Artifact | Registry / target | Contents |
| --- | --- | --- |
| `tes-lang` | npm (main package) | `bin/tes.js` launcher, the **std library** (`std/`), README |
| `@tes-lang/darwin-arm64` | npm | native `tes` binary for macOS arm64 |
| `@tes-lang/darwin-x64` | npm | native `tes` binary for macOS x64 |
| `@tes-lang/linux-x64-gnu` | npm | native `tes` binary for Linux x64 (glibc) |
| `@tes-lang/linux-arm64-gnu` | npm | native `tes` binary for Linux arm64 (glibc) |
| `@tes-lang/linux-x64-musl` | npm | native `tes` binary for Linux x64 (musl) |
| `@tes-lang/win32-x64` | npm | native `tes.exe` binary for Windows x64 |
| `tes-vscode.vsix` | GitHub release asset | the packaged VS Code extension |

The platform packages are listed as `optionalDependencies` of `tes-lang`; npm
installs only the one whose `os`/`cpu`/`libc` constraints match the host. The
launcher (`npm/tes-lang/bin/tes.js`) resolves that package, sets `TES_STD_DIR`
to the bundled `std/`, and exec's the binary.

## Layout

```
npm/
  tes-lang/                  # main package
    package.json             # bin, files, engines, optionalDependencies pins
    bin/tes.js               # launcher: resolve platform binary, set TES_STD_DIR, exec
    README.md
    std/                     # copied from compiler/std at pack time (git-ignored)
  platform-template/
    package.json             # template stamped per-platform by the generator
  dist/                      # generated platform packages (git-ignored)

scripts/release/
  version.mjs                # single source of truth for the version
  gen-platform-pkgs.mjs      # stamp @tes-lang/<platform> + copy the binary
  local-pack.mjs             # local end-to-end dry run (the verification gate)

.github/workflows/release.yml  # tag v* → build matrix → publish
```

## Std resolution

An npm-installed CLI cannot rely on the repo's `./compiler/std` path, so
`tes_cli` resolves the std library through a fallback chain (implemented in
`tes_check`'s `Config::load`):

1. an explicit **`Std` alias** in the project's `tes.json` wins;
2. otherwise the **`TES_STD_DIR`** env var, if set;
3. otherwise (from-source) whatever the project provides.

The launcher sets `TES_STD_DIR` to the `std/` directory bundled in the main
package, so **projects installed via npm need no `Std` alias**. Setting
`TES_STD_DIR` yourself, or adding an explicit `Std` alias, overrides the bundled
copy.

## Version bump

`scripts/release/version.mjs` is the **single source of truth**. It refuses to
run on a dirty git tree and updates every version in lockstep:

- `compiler/Cargo.toml` `[workspace.package] version` — flows to
  `CARGO_PKG_VERSION`, which is what `tes --version` prints;
- `compiler/Cargo.lock` — the workspace crates' pinned versions;
- `npm/tes-lang/package.json` `version` **and** the `@tes-lang/*`
  `optionalDependencies` pins;
- `npm/platform-template/package.json` `version`;
- `editors/vscode-tes/package.json` `version`.

```console
$ node scripts/release/version.mjs 1.2.3
$ node scripts/release/version.mjs --print   # show the current version
```

Commit the bump, then tag:

```console
$ git commit -am "release 1.2.3"
$ git tag v1.2.3
$ git push origin main v1.2.3
```

The tag's version must match the committed version — CI derives `VERSION` from
the tag (`v1.2.3` → `1.2.3`) and stamps it into the platform packages.

## Local dry run (the verification gate)

Before tagging, run the full pipeline locally for your host platform:

```console
$ node scripts/release/local-pack.mjs
```

It: builds the host binary (`cargo build --release -p tes_cli`), copies
`compiler/std` into the main package, stamps the host `@tes-lang/<platform>`
package, `npm pack`s both, installs the tarballs into a throwaway temp project,
scaffolds a hello project with a **minimal `tes.json` (no `Std` alias)**, runs
`npx tes check` and `npx tes build`, executes the emitted dist under Node, and
asserts it prints `Hello from tes!`. It also sanity-checks the tarball file
lists (std present, no `target/`, no tests). Any failing step exits non-zero.

## CI pipeline (`.github/workflows/release.yml`)

Triggered on `push` of a `v*` tag.

1. **`build`** (matrix: macos-14 arm64, macos-13 x64, ubuntu x64 gnu, ubuntu
   arm64 gnu + x64 musl via [`cross`], windows x64): install the Rust toolchain
   and target, `cargo build --release -p tes_cli --target <triple>` (native) or
   `cross build …` (aarch64/musl), then run `gen-platform-pkgs.mjs` to stamp the
   platform package and copy the binary. Each package is uploaded as an artifact.
2. **`publish-npm`** (needs `build`): download all platform-package artifacts,
   then `npm publish --provenance --access public` **each platform package
   first**, and finally the main `tes-lang` package (with `compiler/std` copied
   into it). Publishing platforms first guarantees the main package's
   `optionalDependencies` resolve on the registry. Auth is the `NPM_TOKEN`
   secret; provenance uses the workflow's OIDC token (`id-token: write`).
3. **`vscode-extension`** (needs `build`): `vsce package` the extension and
   attach the `.vsix` to the GitHub release. Marketplace publish is a **manual
   step by default**; it runs automatically only if a `VSCE_PAT` secret is set.

[`cross`]: https://github.com/cross-rs/cross

## One-time setup / caveats

- **npm names must be registered.** `tes-lang` and the `@tes-lang` scope must be
  claimed on the npm registry by the maintainer before the first publish
  (availability can't be verified offline). If a name is taken, rename the main
  package and the scope consistently in `npm/`, `scripts/release/*`, and the
  launcher's `SUPPORTED`/package-name construction.
- **`NPM_TOKEN`** — an automation token with publish rights, added as a repo
  secret. For provenance, the repo's npm publishes must come from this workflow.
- **`VSCE_PAT`** (optional) — a VS Code Marketplace Personal Access Token, only
  needed to automate the marketplace publish; otherwise upload the `.vsix`
  manually from the GitHub release.
- The VS Code extension's `publisher` (`editors/vscode-tes/package.json`) must
  be a real Marketplace publisher you own before `vsce publish` will succeed.
