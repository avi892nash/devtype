# Diagnostic-code coverage table

Every `ErrCode` in `compiler/crates/devtype_base/src/err_code.rs` must have at least
one test (or conformance fixture) that **triggers** it through the real compiler
pipeline — `lex`/`parse_file`, `devtype_check::analyze`/`check_types`/`verify_foreign`,
the `devtype_ffi::scan`/`verify_companion` scanner, or the `devtype_bundle` builder — as
opposed to constructing a `Diagnostic` by hand or deserializing one from a
`diag.json`.

The `render/` fixtures under `tests/conformance/fixtures/render/` build their
diagnostic from `diag.json` and only exercise the *renderer*; they do **not**
count as trigger coverage and are intentionally excluded from this table.

This table is checked by `crates/devtype_cli/tests/coverage_audit.rs`, which asserts:

- every `ErrCode::ALL` code appears in the table exactly once (no missing, no
  stale rows),
- every referenced test file exists on disk and defines the cited function
  (`fn <name>`), and
- the cited file actually mentions the code — the `"E-..."` string literal or
  its `ErrCode::Variant` path — so a row cannot silently point at an unrelated
  test.

Paths are relative to `compiler/`. The `test` column names the triggering test
function (`file::fn`); where several tests trigger a code, one representative is
listed.

| code | ErrCode | test |
| --- | --- | --- |
| E-PARSE | Parse | crates/devtype_syntax/tests/decl_tests.rs::neg_module_let_without_annotation |
| E-MATCH-EXHAUST | MatchExhaust | crates/devtype_check/tests/effects.rs::match_missing_enum_variant |
| W-MATCH-UNREACHABLE | MatchUnreachable | crates/devtype_check/tests/effects.rs::match_unreachable_after_wildcard |
| E-TYPE-MISMATCH | TypeMismatch | crates/devtype_check/tests/typecheck.rs::neg_call_arg_mismatch |
| E-ARITY | Arity | crates/devtype_check/tests/typecheck.rs::neg_call_arity |
| E-NO-INSTANCE | NoInstance | crates/devtype_check/tests/typecheck.rs::neg_eq_without_instance |
| E-UNKNOWN-FIELD | UnknownField | crates/devtype_check/tests/typecheck.rs::neg_unknown_field_access |
| E-LAMBDA-INFER | LambdaInfer | crates/devtype_check/tests/typecheck.rs::neg_lambda_no_expected_type |
| E-PRIVATE-FIELD | PrivateField | crates/devtype_check/tests/typecheck.rs::neg_private_field_cross_module |
| E-THROWS-CTX | ThrowsCtx | crates/devtype_check/tests/effects.rs::throws_call_without_color |
| E-TRY-PURE | TryPure | crates/devtype_check/tests/effects.rs::trycatch_on_pure_call_is_pure |
| E-CATCH-TYPE | CatchType | crates/devtype_check/tests/effects.rs::trycatch_catch_type_mismatch |
| E-QMARK-CTX | QMarkCtx | crates/devtype_check/tests/effects.rs::qmark_ctx_pure_non_result_fn |
| E-QMARK-TYPE | QMarkType | crates/devtype_check/tests/effects.rs::qmark_type_error_mismatch_no_widening |
| E-DO-AMBIG | DoAmbig | crates/devtype_check/tests/effects.rs::do_ambiguous_no_expected_type |
| E-PURE-AMBIG | PureAmbig | crates/devtype_check/tests/effects.rs::pure_ambiguous_outside_do |
| E-NO-MONAD | NoMonad | crates/devtype_check/tests/effects.rs::do_no_monad_instance |
| E-KIND-ARITY | KindArity | crates/devtype_check/tests/typecheck.rs::kind_arity_wrong_arg_count |
| E-KIND-UNAPPLIED | KindUnapplied | crates/devtype_check/tests/typecheck.rs::kind_unapplied_bare_ctor |
| E-KIND-BOUND | KindBound | crates/devtype_check/tests/typecheck.rs::kind_bound_on_ctor_param |
| E-KIND-NEST | KindNest | crates/devtype_syntax/tests/decl_tests.rs::neg_nested_hole_kind_nest |
| E-COHERENCE-DUP | CoherenceDup | crates/devtype_check/tests/typecheck.rs::coherence_duplicate_impl |
| E-COHERENCE-HEAD | CoherenceHead | crates/devtype_syntax/tests/decl_tests.rs::neg_impl_tuple_target_coherence_head |
| E-DERIVE-ORPHAN | DeriveOrphan | crates/devtype_check/tests/typecheck.rs::derive_orphan_wrong_module |
| E-DERIVE-UNSUPPORTED | DeriveUnsupported | crates/devtype_check/tests/typecheck.rs::derive_on_type_alias_is_diagnosed |
| E-DERIVE-FIELD | DeriveField | crates/devtype_check/tests/typecheck.rs::derive_field_missing_instance_names_field_and_instance |
| E-OP-UNKNOWN | OpUnknown | crates/devtype_syntax/tests/fixity_tests.rs::unknown_operator_is_e_op_unknown |
| E-OP-ASSOC | OpAssoc | crates/devtype_syntax/tests/fixity_tests.rs::non_associative_chain_is_e_op_assoc |
| E-OP-RESERVED | OpReserved | crates/devtype_check/tests/typecheck.rs::user_redecl_of_reserved_eq_glyph_is_op_reserved |
| E-OP-DUP | OpDup | crates/devtype_check/tests/typecheck.rs::duplicate_fixity_decl_same_glyph_is_op_dup |
| E-SEALED-IMPORT | SealedImport | crates/devtype_check/tests/resolve_negative.rs::e_sealed_import_static |
| E-MOD-DUP | ModDup | crates/devtype_check/tests/resolve_negative.rs::e_mod_dup_block_vs_file |
| E-PRIVATE-LEAK | PrivateLeak | crates/devtype_check/tests/resolve_negative.rs::e_private_leak |
| E-INIT-CYCLE | InitCycle | crates/devtype_check/tests/resolve_negative.rs::e_init_cycle_two_module |
| E-CHUNK-CONFLICT | ChunkConflict | crates/devtype_bundle/tests/bundle.rs::conflicting_splitting_groups_error |
| W-CHUNK-GROUP-UNKNOWN | ChunkGroupUnknown | crates/devtype_bundle/tests/bundle.rs::unknown_group_module_warns_with_suggestion |
| E-FFI-NESTED | FfiNested | crates/devtype_check/tests/ffi_signature.rs::foreign_member_in_nested_module_block_is_e_ffi_nested |
| E-FFI-MISSING | FfiMissing | crates/devtype_ffi/tests/scan_tests.rs::missing_export_is_error |
| E-FFI-NOFILE | FfiNofile | crates/devtype_ffi/tests/scan_tests.rs::nofile_when_members_but_no_companion |
| E-FFI-PARSE | FfiParse | crates/devtype_ffi/tests/scan_tests.rs::unbalanced_companion_is_e_ffi_parse |
| E-FFI-TOPLEVEL | FfiToplevel | crates/devtype_ffi/tests/scan_tests.rs::toplevel_call_rejected |
| E-FFI-TLA | FfiTla | crates/devtype_ffi/tests/scan_tests.rs::tla_rejected_and_never_opted_out |
| E-FFI-OPTOUT | FfiOptout | crates/devtype_ffi/tests/scan_tests.rs::optout_pragma_without_config_errors |
| E-FFI-CJS | FfiCjs | crates/devtype_ffi/tests/scan_tests.rs::cjs_rejected |
| E-FFI-DEFAULT | FfiDefault | crates/devtype_ffi/tests/scan_tests.rs::export_default_rejected |
| E-FFI-EXPORT-STAR | FfiExportStar | crates/devtype_ffi/tests/scan_tests.rs::export_star_rejected |
| E-FFI-REEXPORT-BARE | FfiReexportBare | crates/devtype_ffi/tests/scan_tests.rs::reexport_bare_rejected |
| E-FFI-IMPORT-DEVTYPE | FfiImportDevType | crates/devtype_ffi/tests/scan_tests.rs::import_tes_output_rejected |
| E-FFI-CROSS-COMPANION | FfiCrossCompanion | crates/devtype_ffi/tests/scan_tests.rs::cross_companion_import_rejected |
| E-FFI-BOUND | FfiBound | crates/devtype_check/tests/ffi_signature.rs::trait_bound_on_foreign_generic |
| E-FFI-ROW | FfiRow | crates/devtype_check/tests/ffi_signature.rs::row_tail_record_in_signature |
| E-FFI-EXCEPT-SHAPE | FfiExceptShape | crates/devtype_check/tests/ffi_signature.rs::custom_error_in_throws |
| W-FFI-EXTRA | FfiExtra | crates/devtype_ffi/tests/scan_tests.rs::extra_export_warns |
| W-FFI-ORPHAN | FfiOrphan | crates/devtype_ffi/tests/scan_tests.rs::orphan_when_companion_but_no_members |
| W-FFI-ARITY | FfiArity | crates/devtype_ffi/tests/scan_tests.rs::arity_mismatch_warns |
| W-FFI-REL-DYNIMPORT | FfiRelDynimport | crates/devtype_ffi/tests/scan_tests.rs::rel_dynimport_in_body_warns |
| W-FFI-EVAL | FfiEval | crates/devtype_ffi/tests/scan_tests.rs::eval_disables_shaking |
| W-FFI-GENERIC-RETURN | FfiGenericReturn | crates/devtype_check/tests/ffi_signature.rs::bare_generic_return_and_phantom |
| W-FFI-PHANTOM | FfiPhantom | crates/devtype_check/tests/ffi_signature.rs::bare_generic_return_and_phantom |
</content>
</invoke>
