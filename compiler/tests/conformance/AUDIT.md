# Docs-clause → test audit (M11)

Walks the normative claims in `docs/reference/{syntax,errors,js-output,interfaces,cli,config,std,bundling}.md`
and the `grammar/devtype.ebnf` rulings, mapping each testable claim (typing rule,
lowering shape, precedence/associativity, incremental guarantee, tree-shaking
guarantee, diagnostic trigger, round-trip/byte-identity) to the test that
exercises it. Paths are relative to `compiler/`.

Three sections: **backed** (claim → test), **newly backed in M11** (tests added
by this milestone), and **flagged** (documented but not yet tested, or
self-declared aspirational).

## 1. Backed normative claims (representative)

| Claim (source) | Backing test |
| --- | --- |
| Precedence bands: `and`/`or` loosest, user ops middle, arithmetic tightest (syntax.md; devtype.ebnf `OpExpr`) | crates/devtype_syntax/tests/fixity_tests.rs::{arithmetic_binds_tighter_than_eq, and_binds_looser_than_eq, concat_binds_tighter_than_eq, cmp_binds_tighter_than_eq, mixed_band_reassociates_by_precedence} |
| Gt-splitting of `>>` closing nested `TypeArgs` (devtype.ebnf §602-606) | crates/devtype_syntax/tests/parser_tests.rs::{gt_split_double, gt_split_with_comma, gt_split_triple, gt_split_effect_option, shift_op_stays_opchain_in_expr} |
| Comments win over maximal munch (`a+//x` → `a`,`+`,comment) (syntax.md lexer) | crates/devtype_syntax/tests/lexer_tests.rs::op_munch_stops_before_comment |
| Template byte-identity in JS output (js-output.md) | crates/devtype_codegen/tests/emit.rs::{template_emits_byte_identical_js_literal, template_plain_emits_backticks, interpolation_to_template_literal} |
| `?` context table rows C1–C9 each have a fixture (errors.md / guide) | crates/devtype_check/tests/effects.rs::{c1_result_fn … c9_throws_fn_result_operand} (1:1 map) |
| Panic-transparency of `!` through try/catch (js-output.md) | crates/devtype_codegen/tests/emit.rs::trycatch_runs_catches_typed_channel_but_not_panic |
| Explain-rebuild label wording (cli.md / interfaces.md) | crates/devtype_cli/tests/exit_gates.rs::{scenario_a … scenario_e} (exact strings `rebuilt (first build)`, `cache-hit … body check skipped`, `rebuilt (interface changed: App.A)`, …) |
| `.dti` = body-erased syntactic projection; hash stable/deterministic; round-trip (interfaces.md) | crates/devtype_types/tests/dti_unit.rs::* |
| Body edit → 0 dependents; signature edit ripples & stops (interfaces.md incremental) | crates/devtype_cli/tests/exit_gates.rs::{scenario_a, scenario_b, reexport_signature_edit_propagates_through_barrel} |
| Manifest determinism (double build byte-identical) (bundling.md) | crates/devtype_bundle/tests/bundle.rs::* |
| `E-CHUNK-CONFLICT` / `W-CHUNK-GROUP-UNKNOWN` (bundling.md) | crates/devtype_bundle/tests/bundle.rs::{conflicting_splitting_groups_error, unknown_group_module_warns_with_suggestion} |
| Private (unreferenced) decl shaken from every chunk (bundling.md / js-output.md) | crates/devtype_bundle/tests/bundle.rs::tree_shaking_entry_excludes_toolbar_and_layout (the `layout` half) |
| Full FFI scanner + signature diagnostic families (guide/16-ffi.md) | crates/devtype_ffi/tests/scan_tests.rs::*, crates/devtype_check/tests/ffi_signature.rs::* |
| Whole diagnostic-code inventory triggered through the real pipeline | see tests/conformance/COVERAGE.md (checked by crates/devtype_cli/tests/coverage_audit.rs) |

(The complete code→trigger map is `tests/conformance/COVERAGE.md`; this audit does
not duplicate every row.)

## 2. Newly backed in M11

| Claim (source) | Test added |
| --- | --- |
| `E-FFI-NESTED`: a `foreign` member in a nested `module` block (errors.md; devtype.ebnf `ModuleBlock`; interfaces.md). Implemented but previously untested. | crates/devtype_check/tests/ffi_signature.rs::foreign_member_in_nested_module_block_is_e_ffi_nested |
| `E-FFI-PARSE`: an unbalanced companion does not parse as ESM (guide/16-ffi.md). Previously only a render fixture. | crates/devtype_ffi/tests/scan_tests.rs::unbalanced_companion_is_e_ffi_parse |
| CLI exit code `2` = misuse: unknown subcommand/flag, or a `devtype.json` that failed to load (cli.md §Exit codes). Only `0`/`1` were previously asserted. | crates/devtype_cli/tests/exit_gates.rs::misuse_returns_exit_code_2 |
| Gt-splitting of `>>`/`>>>` when closing `Generics` / `CtorHoles` / `ImplArgs` (not just `TypeArgs`) (devtype.ebnf §602-606). Only `TypeArgs` was exercised. | crates/devtype_syntax/tests/decl_tests.rs::gt_split_closes_generics_ctorholes_and_impl_args |
| `throws` discharge through a function-TYPE ALIAS (`type H = (Int) -> Int throws String`) — the M11 backlog fix; the aliased-pure dual still counts pure. | crates/devtype_check/tests/effects.rs::{trycatch_through_throwing_fn_alias_discharges, trycatch_through_pure_fn_alias_is_pure} |

## 3. Flagged: documented but not yet tested / aspirational

These are documented normative surfaces with **no** backing test. Where the
behavior is implemented but untested it is a coverage gap; where the docs
themselves declare it not-yet-true it is aspirational. None were silently
skipped — they are recorded here and in the M11 report.

| Claim (source) | Status | Note |
| --- | --- | --- |
| Tree-shaking of an *exported-but-never-namespace-accessed* member from the async chunk (bundling.md:164-169; js-output.md:394-397) — the headline cross-split shake theorem | IMPLEMENTED, UNTESTED | The existing `tree_shaking_entry_excludes_toolbar_and_layout` proves private-decl shaking and that `toolbar`'s declaration does not leak to the *entry* chunk, but in `examples/app` both async exports (`mount`, `toolbar`) are accessed via `m.`, so a dropped *exported* member is never exercised. A backing test needs a self-contained temp project (or a new unused export on the example app, which would ripple into codegen goldens); deferred to avoid disturbing goldens in the hardening milestone. |
| Loader `Timeout` → `Err(Timeout)` and `opts.retry` attempts (bundling.md:110-133; loader.rs:53-76) | IMPLEMENTED, UNTESTED | `bundle.rs::node_loads_entry_and_resolves_async_chunk` drives only the `Fetch` error path. A Node driver invoking `__devtypeImport` with a slow/hanging loader + `{timeout}` / `{retry}` is needed. |
| `(Max) < count` escape-hatch type-checks against a bare constructor after the parser commits `Upper <` to type args (syntax.md:189) | PARTIAL | Parse commit is backed (`parser_tests.rs::upper_lt_commits_and_helps`); the positive type-check end-to-end is untested. Minor. |
| `--accurate-sizes` stdout header `Sizes: accurate` vs `Sizes: estimate`; `build` chunk-table row format (cli.md:68-78) | IMPLEMENTED, UNTESTED | Size *measurement* is backed (`bundle.rs::accurate_sizes_when_terser_available`); the printed header/row wording has no stdout snapshot. |
| `minify`, `sourceMaps` config keys (config.md:136-138) | ASPIRATIONAL | Docs self-declare "recognized but not yet consumed by the current build." Source-map *merge* story in bundling.md:63-67 is correspondingly partly aspirational; no source-map-content test exists. |
| `conditions`, `exports`, `package`, `barrelHints` config keys (config.md:151-152; interfaces.md:94 `barrelHints.eagerCheck`) | ASPIRATIONAL | Docs self-declare "recognized but not yet consumed." |
| `ffi.devAssertions` — dev-mode boundary assertions around foreign bindings (config.md; guide/16-ffi.md) | ASPIRATIONAL | Codegen emits no calls to the `$ffi`/`$num`/`$str`/`$recordOf` witnesses (they ship as identity-passthrough in `std/Prim.ffi.js`). Doc text corrected in M11 to mark this planned-not-emitted. |
| "Optional monomorphizing pass inlines dictionaries away entirely" (js-output.md:174) | ASPIRATIONAL (optional) | Documented as optional; the default dictionary-threading path IS tested (`emit.rs::impl_lowers_to_dictionary`, `generic_eq_routes_through_dictionary`). |
</content>
