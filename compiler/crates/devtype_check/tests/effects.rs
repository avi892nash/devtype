//! M5 effects-checker tests: `throws`/`async` coloring, the C1–C9 `?` table,
//! `try { } catch`, `!`, `do`-notation over each `DoKind`, `pure`, the `for`
//! comprehension (a pure `map`; iterating effects collects them), and `match`
//! exhaustiveness + usefulness.

use std::path::PathBuf;

use devtype_base::Interner;
use devtype_check::{analyze, check_types, Config};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn cfg() -> Config {
    Config::load(&repo_root().join("devtype.json")).unwrap().0
}

fn std_root() -> PathBuf {
    repo_root().join("compiler/std")
}

/// A tiny deterministic hash to keep scratch dirs distinct.
fn hash(s: &str) -> u64 {
    let mut h = 1469598103934665603u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// Run the pipeline over one module `src` (+ std/). Returns ALL diagnostic
/// codes (errors and warnings).
fn codes(name: &str, src: &str) -> Vec<String> {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-fx-{}-{}-{}",
        name,
        std::process::id(),
        hash(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let out: Vec<String> = ti
        .diags
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    out
}

fn has(codes: &[String], code: &str) -> bool {
    codes.iter().any(|c| c == code)
}

/// Like [`codes`] but returns the full diagnostics, for tests that assert the
/// rich parts (labels / notes / helps) of an emission.
fn diags(name: &str, src: &str) -> Vec<devtype_base::Diagnostic> {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-fxd-{}-{}-{}",
        name,
        std::process::id(),
        hash(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let _ = std::fs::remove_dir_all(&scratch);
    ti.diags
}

/// The effect/match diagnostic codes M5 introduces — a positive fixture must
/// emit none of them (nor a plain type mismatch).
const EFFECT_CODES: &[&str] = &[
    "E-THROWS-CTX",
    "E-TRY-PURE",
    "E-CATCH-TYPE",
    "E-QMARK-CTX",
    "E-QMARK-TYPE",
    "E-DO-AMBIG",
    "E-PURE-AMBIG",
    "E-NO-MONAD",
    "E-MATCH-EXHAUST",
    "E-TYPE-MISMATCH",
];

fn assert_clean(name: &str, src: &str) {
    let cs = codes(name, src);
    for c in EFFECT_CODES {
        assert!(!has(&cs, c), "{name}: unexpected `{c}` in {cs:?}");
    }
}

// ===========================================================================
// The C1–C9 `?` table (one positive fixture each)
// ===========================================================================

#[test]
fn c1_result_fn() {
    let src = "module M\n\
        export function f(r: Result<Int, String>) -> Result<Int, String> {\n\
        \x20 let x = r?\n\
        \x20 Ok(x)\n\
        }\n";
    assert_clean("c1", src);
}

#[test]
fn c2_option_fn() {
    let src = "module M\n\
        export function f(o: Option<Int>) -> Option<Int> {\n\
        \x20 let x = o?\n\
        \x20 Some(x)\n\
        }\n";
    assert_clean("c2", src);
}

#[test]
fn c3_async_result_fn() {
    let src = "module M\n\
        export async function f(r: Result<Int, String>) -> Result<Int, String> {\n\
        \x20 let x = r?\n\
        \x20 Ok(x)\n\
        }\n";
    assert_clean("c3", src);
}

#[test]
fn c4_do_result() {
    let src = "module M\n\
        export function f(r: Result<Int, String>) -> Result<Int, String> {\n\
        \x20 do {\n\
        \x20   let a <- r\n\
        \x20   let b = r?\n\
        \x20   pure(a + b)\n\
        \x20 }\n\
        }\n";
    assert_clean("c4", src);
}

#[test]
fn c5_do_option() {
    let src = "module M\n\
        export function f(o: Option<Int>) -> Option<Int> {\n\
        \x20 do {\n\
        \x20   let a <- o\n\
        \x20   let b = o?\n\
        \x20   pure(a + b)\n\
        \x20 }\n\
        }\n";
    assert_clean("c5", src);
}

#[test]
fn c6_do_promise_nesting_result() {
    let src = "module M\n\
        export function mk() -> Result<Int, String> = Ok(1)\n\
        export function f() -> Promise<Result<Int, String>> {\n\
        \x20 do {\n\
        \x20   let b = mk()?\n\
        \x20   pure(Ok(b))\n\
        \x20 }\n\
        }\n";
    assert_clean("c6", src);
}

#[test]
fn c7_do_effect_nesting_result() {
    let src = "module M\n\
        export function mk() -> Result<Int, String> = Ok(1)\n\
        export function f() -> Effect<Result<Int, String>> {\n\
        \x20 do {\n\
        \x20   let b = mk()?\n\
        \x20   pure(Ok(b))\n\
        \x20 }\n\
        }\n";
    assert_clean("c7", src);
}

#[test]
fn c8_lambda_result_return() {
    let src = "module M\n\
        export function apply1(f: (Int) -> Result<Int, String>, x: Int) -> Result<Int, String> = f(x)\n\
        export function mk(n: Int) -> Result<Int, String> = Ok(n)\n\
        export function use() -> Result<Int, String> = apply1((y) => {\n\
        \x20 let z = mk(y)?\n\
        \x20 Ok(z)\n\
        }, 3)\n";
    assert_clean("c8", src);
}

#[test]
fn c9_throws_fn_result_operand() {
    let src = "module M\n\
        export function mk() -> Result<Int, String> = Ok(1)\n\
        export function f() -> Int throws String {\n\
        \x20 let x = mk()?\n\
        \x20 x\n\
        }\n";
    assert_clean("c9", src);
}

// ===========================================================================
// `?` negatives
// ===========================================================================

#[test]
fn qmark_ctx_pure_non_result_fn() {
    // `?` in a function returning neither Result nor Option (not throws).
    let src = "module M\n\
        export function f(r: Result<Int, String>) -> Int {\n\
        \x20 let x = r?\n\
        \x20 x\n\
        }\n";
    assert!(has(&codes("qmc", src), "E-QMARK-CTX"));
}

#[test]
fn qmark_ctx_lambda_barrier() {
    // `?` inside a lambda whose return is Int, even though the enclosing fn is
    // Result — a lambda is a hard barrier (never falls through).
    let src = "module M\n\
        export function apply1(f: (Int) -> Int, x: Int) -> Int = f(x)\n\
        export function mk() -> Result<Int, String> = Ok(1)\n\
        export function use() -> Result<Int, String> {\n\
        \x20 let r = apply1((y) => {\n\
        \x20   let z = mk()?\n\
        \x20   z\n\
        \x20 }, 3)\n\
        \x20 Ok(r)\n\
        }\n";
    assert!(has(&codes("qmbar", src), "E-QMARK-CTX"));
}

#[test]
fn qmark_type_error_mismatch_no_widening() {
    // Operand error `String` vs the function's error `Bool` — exact match only.
    let src = "module M\n\
        export function mk() -> Result<Int, String> = Ok(1)\n\
        export function f() -> Result<Int, Bool> {\n\
        \x20 let x = mk()?\n\
        \x20 Ok(x)\n\
        }\n";
    assert!(has(&codes("qmt", src), "E-QMARK-TYPE"));
}

#[test]
fn qmark_type_option_in_result_fn() {
    // Mixing an Option operand in a Result do block is a type error.
    let src = "module M\n\
        export function f(o: Option<Int>) -> Result<Int, String> {\n\
        \x20 do {\n\
        \x20   let b = o?\n\
        \x20   Ok(b)\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("qmt2", src), "E-QMARK-TYPE"));
}

#[test]
fn qmark_ctx_user_monad_do() {
    let src = user_monad_prelude(
        "export function bad(w: Writer<Int>) -> Writer<Int> {\n\
        \x20 do {\n\
        \x20   let a <- w\n\
        \x20   let b = w?\n\
        \x20   pure(a)\n\
        \x20 }\n\
        }\n",
    );
    assert!(has(&codes("qmuser", &src), "E-QMARK-CTX"));
}

// ===========================================================================
// `throws` / `async` coloring
// ===========================================================================

#[test]
fn throws_call_without_color() {
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int = thrower()\n";
    assert!(has(&codes("thctx", src), "E-THROWS-CTX"));
}

#[test]
fn throws_color_mismatch() {
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int throws Bool {\n\
        \x20 thrower()\n\
        }\n";
    assert!(has(&codes("thmis", src), "E-THROWS-CTX"));
}

#[test]
fn throws_same_color_propagates() {
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int throws String {\n\
        \x20 thrower()\n\
        }\n";
    assert_clean("thok", src);
}

#[test]
fn try_on_throwing_call_ok() {
    // The old `try thrower()` operand form was removed (revision 2026-07-08);
    // the equivalent try/catch block reifies the throw into a value cleanly.
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Result<Int, String> {\n\
        \x20 try { Ok(thrower()) } catch (e: String) { Err(e) }\n\
        }\n";
    assert_clean("tryok", src);
}

#[test]
fn trycatch_on_pure_call_is_pure() {
    // A try block whose only call is a PROVABLY non-throwing (resolved) call has
    // nothing to catch: `E-TRY-PURE`. A declared `foreign function` resolves to
    // a real signature with a trustworthy `throws`-color (verified against its
    // companion in M8), so it discharges/fires exactly like a native call — see
    // `trycatch_on_pure_foreign_call_is_pure` below. Only a GENUINELY unknown
    // callee type (`Ty::Var`/`Ty::Error` — an unknown record-field call) stays
    // permissive.
    let src = "module M\n\
        export function pure1() -> Int = 0\n\
        export function caller() -> Int {\n\
        \x20 try { pure1() } catch (e: String) { 0 }\n\
        }\n";
    assert!(has(&codes("trypure", src), "E-TRY-PURE"));
}

#[test]
fn trycatch_on_pure_foreign_call_is_pure() {
    // M8 permissiveness closure: a `foreign function` with NO `throws` color is
    // trusted-pure now that its companion is verified, so a try/catch over it
    // is `E-TRY-PURE` — no foreign-specific suppression.
    let src = "module M\n\
        export foreign function pureF() -> Int\n\
        export function caller() -> Int {\n\
        \x20 try { pureF() } catch (e: String) { 0 }\n\
        }\n";
    assert!(has(&codes("try_foreign_pure", src), "E-TRY-PURE"));
}

#[test]
fn trycatch_on_throwing_foreign_call_discharges() {
    // The dual: a colored `foreign function ... throws JsError` discharges
    // against a matching catch frame — no `E-TRY-PURE`, no `E-THROWS-CTX`.
    let src = "module M\n\
        export foreign function parseF(s: String) -> Int throws JsError\n\
        export function caller(s: String) -> Result<Int, JsError> {\n\
        \x20 try { Ok(parseF(s)) } catch (e: JsError) { Err(e) }\n\
        }\n";
    assert_clean("try_foreign_throws", src);
}

#[test]
fn trycatch_on_pure_fn_value_is_pure() {
    // A call through a first-class FUNCTION VALUE whose type is provably pure
    // (`throws: None`) must fire `E-TRY-PURE` just like a direct pure call — the
    // callee's TYPE, not its resolution kind, decides. (Deferred Batch C fix:
    // the fn-value path used to `note_unresolved_call()` unconditionally and
    // wrongly suppress `E-TRY-PURE`.)
    let src = "module M\n\
        export function pure1(n: Int) -> Int = n\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   let g = pure1\n\
        \x20   g(1)\n\
        \x20 } catch (e: String) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("trypure_fnval", src), "E-TRY-PURE"));
}

#[test]
fn trycatch_on_throwing_fn_value_discharges() {
    // The dual: a fn value whose TYPE carries `throws String` still discharges
    // against the catch frame (no `E-TRY-PURE`, no `E-THROWS-CTX`), so a
    // first-class `throws` callee cannot launder its color OR spuriously trip
    // the pure-try lint.
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   let g = thrower\n\
        \x20   g()\n\
        \x20 } catch (e: String) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert_clean("trypure_fnval_throws", src);
}

// ---------------------------------------------------------------------------
// `try { } catch (e: T) { }` block-expression (generalized-effects v5)
// ---------------------------------------------------------------------------

#[test]
fn trycatch_discharges_in_uncolored_fn_ok() {
    // The try block is the only place a non-throwing function may call
    // throwable code; the catch provides the handler.
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   thrower()\n\
        \x20 } catch (e: String) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert_clean("trycatch_ok", src);
}

#[test]
fn trycatch_binder_has_declared_type() {
    // The catch binder is usable at its declared type (`String` here, passed to
    // a `String -> Int` function).
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function len(s: String) -> Int = 0\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   thrower()\n\
        \x20 } catch (e: String) {\n\
        \x20   len(e)\n\
        \x20 }\n\
        }\n";
    assert_clean("trycatch_binder", src);
}

#[test]
fn trycatch_catch_type_mismatch() {
    // The catch type must equal the thrown error type after alias expansion.
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   thrower()\n\
        \x20 } catch (e: Bool) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("catchty", src), "E-CATCH-TYPE"));
}

#[test]
fn trycatch_catch_type_diag_is_rich() {
    // The E-CATCH-TYPE emission carries the same rich parts as the render
    // fixture (tests/conformance/fixtures/render/e-catch-type/): a secondary
    // label on the catch type annotation, a note, and a help.
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   thrower()\n\
        \x20 } catch (e: Bool) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    let ds = diags("catchty_rich", src);
    let d = ds
        .iter()
        .find(|d| d.code.code_str() == "E-CATCH-TYPE")
        .expect("expected an E-CATCH-TYPE diagnostic");
    assert!(
        d.message.contains("throws `String`") && d.message.contains("binds `Bool`"),
        "headline names both types: {}",
        d.message
    );
    assert!(
        d.labels
            .iter()
            .any(|l| l.message.contains("the catch binds `Bool` here")),
        "secondary label on the catch type: {:?}",
        d.labels.iter().map(|l| &l.message).collect::<Vec<_>>()
    );
    assert!(
        d.notes.iter().any(|n| n.contains("exactly one error type")),
        "note present: {:?}",
        d.notes
    );
    assert!(
        d.helps
            .iter()
            .any(|h| h.contains("change the catch to `catch (e: String)`")),
        "help suggests the exact fix: {:?}",
        d.helps
    );
}

#[test]
fn trycatch_empty_try_is_pure() {
    // A try block with no throwable call has nothing to catch: `E-TRY-PURE`.
    let src = "module M\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   0\n\
        \x20 } catch (e: String) {\n\
        \x20   1\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("trycatch_pure", src), "E-TRY-PURE"));
}

#[test]
fn trycatch_blocks_same_type() {
    // Both blocks must produce the whole construct's type (like if/else): a
    // catch block of the wrong type is a plain type mismatch.
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   thrower()\n\
        \x20 } catch (e: String) {\n\
        \x20   true\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("trycatch_ty", src), "E-TYPE-MISMATCH"));
}

#[test]
fn trycatch_nested_lambda_does_not_inherit_capability() {
    // A throwable call inside a lambda nested in the try block is NOT discharged
    // by the try (a hard coloring boundary): the lambda is uncolored, so the
    // call is `E-THROWS-CTX`.
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function run(f: (Int) -> Int) -> Int = f(0)\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   run((x) => thrower())\n\
        \x20 } catch (e: String) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("trycatch_lam", src), "E-THROWS-CTX"));
}

#[test]
fn trycatch_handles_awaited_async_throws() {
    // The spec pattern (generalized-effects §1): inside a try block, `await` of
    // an async-`throws E` callee is handled by the catch — it yields the plain
    // payload (NOT Result<T, E>), counts as a throwable (no E-TRY-PURE), and
    // needs no `throws` color on the enclosing (async) function.
    let src = "module M\n\
        export async function fetchN() -> Int throws String = 0\n\
        export async function asResult() -> Result<Int, String> {\n\
        \x20 try {\n\
        \x20   let n = await fetchN()\n\
        \x20   Ok(n)\n\
        \x20 } catch (e: String) {\n\
        \x20   Err(e)\n\
        \x20 }\n\
        }\n";
    assert_clean("trycatch_await", src);
}

#[test]
fn trycatch_awaited_async_throws_type_mismatch() {
    // An awaited async-`throws E` rejection lands in the catch, so E must equal
    // the catch type — else E-CATCH-TYPE.
    let src = "module M\n\
        export async function fetchN() -> Int throws String = 0\n\
        export async function bad() -> Int {\n\
        \x20 try {\n\
        \x20   await fetchN()\n\
        \x20 } catch (e: Bool) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("trycatch_await_mis", src), "E-CATCH-TYPE"));
}

#[test]
fn trycatch_qmark_on_matching_result_ok() {
    // C9 catch-frame form (ruling 2026-07-08): inside a try block, `?` on
    // `Result<T, E>` with E equal to the catch type is legal in an otherwise
    // uncolored function (unwrap-or-throw; the catch receives the Err). It also
    // counts as a throwable, so no E-TRY-PURE.
    let src = "module M\n\
        export function may(x: Int) -> Result<Int, String> = Ok(x)\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   may(1)? + 1\n\
        \x20 } catch (e: String) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert_clean("trycatch_qmark", src);
}

#[test]
fn trycatch_qmark_result_error_mismatch() {
    // `?` inside a try block whose Err type differs from the catch type: the
    // thrown Err would land in a catch of the wrong type — E-CATCH-TYPE.
    let src = "module M\n\
        export function may(x: Int) -> Result<Int, String> = Ok(x)\n\
        export function caller() -> Int {\n\
        \x20 try {\n\
        \x20   may(1)? + 1\n\
        \x20 } catch (e: Bool) {\n\
        \x20   0\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("trycatch_qmark_mis", src), "E-CATCH-TYPE"));
}

#[test]
fn try_await_async_throws_ok() {
    // The old `try await fa()` operand form was removed (revision 2026-07-08);
    // awaiting an async-`throws` call inside a try/catch block discharges the
    // rejection cleanly (the await requires an `async` enclosing function).
    let src = "module M\n\
        export async function fa() -> Int throws String = 0\n\
        export async function consume() -> Result<Int, String> {\n\
        \x20 try { Ok(await fa()) } catch (e: String) { Err(e) }\n\
        }\n";
    assert_clean("tryawait", src);
}

#[test]
fn await_outside_async() {
    let src = "module M\n\
        export async function ap() -> Int = 0\n\
        export function f() -> Int {\n\
        \x20 await ap()\n\
        }\n";
    assert!(has(&codes("awaitctx", src), "E-TYPE-MISMATCH"));
}

#[test]
fn async_await_qmark_reifies() {
    // `await fa()?` — an async-throws callee, awaited in a non-throws async
    // caller, reifies into `Result` which `?` then unwraps (C3, showcase shape).
    let src = "module M\n\
        export async function fa() -> Int throws String = 0\n\
        export async function g() -> Result<Int, String> {\n\
        \x20 let x = await fa()?\n\
        \x20 Ok(x)\n\
        }\n";
    assert_clean("awaitqmark", src);
}

#[test]
fn async_await_same_color_propagates() {
    let src = "module M\n\
        export async function fa() -> Int throws String = 0\n\
        export async function g() -> Int throws String {\n\
        \x20 await fa()\n\
        }\n";
    assert_clean("awaitprop", src);
}

// ===========================================================================
// do-notation over each DoKind + ambiguity
// ===========================================================================

#[test]
fn do_effect_kind() {
    let src = "module M\n\
        import Std.Ref (Ref)\n\
        export function f() -> Effect<Int> {\n\
        \x20 do {\n\
        \x20   let r <- Ref.new(0)\n\
        \x20   Ref.read(r)\n\
        \x20 }\n\
        }\n";
    assert_clean("doeff", src);
}

#[test]
fn do_effect_for_sequenced() {
    // `for` is a pure comprehension: iterating over effects COLLECTS them into
    // `Array<Effect<Unit>>`. To run them, sequence the collection explicitly
    // (`|> sequenceAll`) as an ordinary do-block spine expression.
    let src = "module M\n\
        import Std.Ref (Ref)\n\
        import Std.Effect (sequenceAll)\n\
        export function f(xs: Array<Int>) -> Effect<Int> {\n\
        \x20 do {\n\
        \x20   let r <- Ref.new(0)\n\
        \x20   for x in xs {\n\
        \x20     Ref.modify(r, (n) => n + x)\n\
        \x20   } |> sequenceAll\n\
        \x20   Ref.read(r)\n\
        \x20 }\n\
        }\n";
    assert_clean("dofor", src);
}

#[test]
fn for_over_effects_collects_array() {
    // A `for` whose body is `Effect<Unit>` produces an `Array<Effect<Unit>>` —
    // legal in a pure function, running nothing.
    let src = "module M\n\
        import Std.Ref (Ref)\n\
        export function jobs(rs: Array<Ref<Int>>) -> Array<Effect<Unit>> {\n\
        \x20 for r in rs {\n\
        \x20   Ref.modify(r, (n) => n + 1)\n\
        \x20 }\n\
        }\n";
    assert_clean("forcollect", src);
}

#[test]
fn do_dict_user_monad() {
    let src = user_monad_prelude(
        "export function logged(x: Int) -> Writer<Int> {\n\
        \x20 do {\n\
        \x20   let a <- tell(x)\n\
        \x20   pure(a)\n\
        \x20 }\n\
        }\n",
    );
    assert_clean("dodict", &src);
}

#[test]
fn do_ambiguous_no_expected_type() {
    // A do block whose type cannot be determined bidirectionally.
    let src = "module M\n\
        export function mk() -> Option<Int> = Some(1)\n\
        export function f() -> Int {\n\
        \x20 let x = do {\n\
        \x20   let a <- mk()\n\
        \x20   pure(a)\n\
        \x20 }\n\
        \x20 0\n\
        }\n";
    assert!(has(&codes("doambig", src), "E-DO-AMBIG"));
}

#[test]
fn do_no_monad_instance() {
    // A do block whose head has no Monad instance.
    let src = "module M\n\
        export enum Box<T> { Wrap(T) }\n\
        export function f() -> Box<Int> {\n\
        \x20 do {\n\
        \x20   let a <- Wrap(1)\n\
        \x20   pure(a)\n\
        \x20 }\n\
        }\n";
    assert!(has(&codes("nomonad", src), "E-NO-MONAD"));
}

#[test]
fn pure_ambiguous_outside_do() {
    let src = "module M\n\
        export function f() -> Int {\n\
        \x20 let x = pure(1)\n\
        \x20 0\n\
        }\n";
    assert!(has(&codes("pureambig", src), "E-PURE-AMBIG"));
}

#[test]
fn pure_ascribed_outside_do_ok() {
    let src = "module M\n\
        export function f() -> Int {\n\
        \x20 let x: Option<Int> = pure(1)\n\
        \x20 0\n\
        }\n";
    assert_clean("pureasc", src);
}

#[test]
fn for_in_pure_function_legal() {
    // `for` is a pure comprehension (revision 2026-07-09): legal anywhere an
    // expression is, with no effect-context requirement. `for n in xs { n * 2 }`
    // types as `Array<Int>`.
    let src = "module M\n\
        export function doubled(xs: Array<Int>) -> Array<Int> {\n\
        \x20 for n in xs {\n\
        \x20   n * 2\n\
        \x20 }\n\
        }\n";
    assert_clean("forpure", src);
}

// ===========================================================================
// `!` unwrap-or-panic
// ===========================================================================

#[test]
fn bang_on_option_ok() {
    let src = "module M\n\
        export function f(o: Option<Int>) -> Int = o!\n";
    assert_clean("bangopt", src);
}

#[test]
fn bang_on_result_ok() {
    let src = "module M\n\
        export function f(r: Result<Int, String>) -> Int = r!\n";
    assert_clean("bangres", src);
}

#[test]
fn bang_on_scalar_is_error() {
    let src = "module M\n\
        export function f(n: Int) -> Int = n!\n";
    assert!(has(&codes("bangbad", src), "E-TYPE-MISMATCH"));
}

// ===========================================================================
// match exhaustiveness + usefulness
// ===========================================================================

#[test]
fn match_exhaustive_enum_ok() {
    let src = "module M\n\
        export enum Shape { Circle(Int), Rect(Int, Int) }\n\
        export function f(s: Shape) -> Int = match s {\n\
        \x20 Circle(r) => r,\n\
        \x20 Rect(w, h) => w,\n\
        }\n";
    assert_clean("mexh", src);
}

#[test]
fn match_missing_enum_variant() {
    let src = "module M\n\
        export enum Shape { Circle(Int), Rect(Int, Int) }\n\
        export function f(s: Shape) -> Int = match s {\n\
        \x20 Circle(r) => r,\n\
        }\n";
    let cs = codes("mmiss", src);
    assert!(has(&cs, "E-MATCH-EXHAUST"), "{cs:?}");
}

#[test]
fn match_literal_without_wildcard() {
    let src = "module M\n\
        export function f(n: Int) -> Int = match n {\n\
        \x20 0 => 1,\n\
        \x20 1 => 2,\n\
        }\n";
    assert!(has(&codes("mlit", src), "E-MATCH-EXHAUST"));
}

#[test]
fn match_literal_with_wildcard_ok() {
    let src = "module M\n\
        export function f(n: Int) -> Int = match n {\n\
        \x20 0 => 1,\n\
        \x20 _ => 2,\n\
        }\n";
    assert_clean("mlitok", src);
}

#[test]
fn match_nested_payload_gap() {
    // `Some(Circle(_))` covered, `Some(Rect(..))` and `None` not.
    let src = "module M\n\
        export enum Shape { Circle(Int), Rect(Int, Int) }\n\
        export function f(o: Option<Shape>) -> Int = match o {\n\
        \x20 Some(Circle(r)) => r,\n\
        \x20 None => 0,\n\
        }\n";
    assert!(has(&codes("mnest", src), "E-MATCH-EXHAUST"));
}

#[test]
fn match_bool_both_cases_ok() {
    let src = "module M\n\
        export function f(b: Bool) -> Int = match b {\n\
        \x20 true => 1,\n\
        \x20 false => 0,\n\
        }\n";
    assert_clean("mbool", src);
}

#[test]
fn match_array_length_classes_gap() {
    // `[]` and `[x]` covered but not longer arrays (no rest pattern).
    let src = "module M\n\
        export function f(xs: Array<Int>) -> Int = match xs {\n\
        \x20 [] => 0,\n\
        \x20 [a] => a,\n\
        }\n";
    assert!(has(&codes("marr", src), "E-MATCH-EXHAUST"));
}

#[test]
fn match_array_with_rest_ok() {
    let src = "module M\n\
        export function f(xs: Array<Int>) -> Int = match xs {\n\
        \x20 [] => 0,\n\
        \x20 [a] => a,\n\
        \x20 [a, b, ..] => b,\n\
        }\n";
    assert_clean("marrok", src);
}

#[test]
fn match_guard_does_not_contribute() {
    // A guarded arm cannot make a match exhaustive; both variants otherwise
    // covered only via the guarded Circle arm.
    let src = "module M\n\
        export enum Shape { Circle(Int), Rect(Int, Int) }\n\
        export function f(s: Shape) -> Int = match s {\n\
        \x20 Circle(r) if r > 0 => r,\n\
        \x20 Rect(w, h) => w,\n\
        }\n";
    assert!(has(&codes("mguard", src), "E-MATCH-EXHAUST"));
}

#[test]
fn match_tuple_gap() {
    // A tuple of bools: `(true, _)` and `(false, true)` leave `(false, false)`.
    let src = "module M\n\
        export function f(p: (Bool, Bool)) -> Int = match p {\n\
        \x20 (true, _) => 1,\n\
        \x20 (false, true) => 2,\n\
        }\n";
    assert!(has(&codes("mtup", src), "E-MATCH-EXHAUST"));
}

#[test]
fn match_tuple_exhaustive_ok() {
    let src = "module M\n\
        export function f(p: (Bool, Bool)) -> Int = match p {\n\
        \x20 (true, _) => 1,\n\
        \x20 (false, _) => 2,\n\
        }\n";
    assert_clean("mtupok", src);
}

#[test]
fn match_unreachable_after_wildcard() {
    let src = "module M\n\
        export enum Shape { Circle(Int), Rect(Int, Int) }\n\
        export function f(s: Shape) -> Int = match s {\n\
        \x20 _ => 0,\n\
        \x20 Circle(r) => r,\n\
        }\n";
    assert!(has(&codes("munreach", src), "W-MATCH-UNREACHABLE"));
}

#[test]
fn match_unreachable_duplicate_variant() {
    let src = "module M\n\
        export enum Shape { Circle(Int), Rect(Int, Int) }\n\
        export function f(s: Shape) -> Int = match s {\n\
        \x20 Circle(r) => r,\n\
        \x20 Rect(w, h) => w,\n\
        \x20 Circle(x) => x,\n\
        }\n";
    assert!(has(&codes("mdup", src), "W-MATCH-UNREACHABLE"));
}

// ===========================================================================
// Adversarial-review regressions (M5)
// ===========================================================================

/// A ctor pattern with too FEW fields must not abort the checker worker; it is
/// reported `E-ARITY` and the exhaustiveness pass runs to completion.
#[test]
fn ctor_pattern_too_few_fields_no_panic() {
    let src = "module M\n\
        export enum C { A(Int, Int) }\n\
        export function f(x: C) -> Int = match x { A(a) => a }\n";
    let cs = codes("arity_few", src);
    assert!(has(&cs, "E-ARITY"), "expected E-ARITY in {cs:?}");
}

/// The same desync one level deeper (`Some(A(x))`) must also not panic.
#[test]
fn nested_ctor_pattern_too_few_fields_no_panic() {
    let src = "module M\n\
        export enum C { A(Int, Int) }\n\
        export function f(o: Option<C>) -> Int = match o { Some(A(x)) => x, None => 0 }\n";
    let cs = codes("arity_few_nested", src);
    assert!(has(&cs, "E-ARITY"), "expected E-ARITY in {cs:?}");
}

/// A `throws` call laundered through a stored function value must still be
/// colored: `let g = thrower; g()` in an uncolored function is `E-THROWS-CTX`.
#[test]
fn indirect_throws_through_value_is_colored() {
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int {\n\
        \x20 let g = thrower\n\
        \x20 g()\n\
        }\n";
    assert!(
        has(&codes("indirect_throws", src), "E-THROWS-CTX"),
        "indirect throws call must be colored"
    );
}

/// An indirect call whose color MATCHES the enclosing function is legal.
#[test]
fn indirect_throws_color_match_ok() {
    let src = "module M\n\
        export function thrower() -> Int throws String = 0\n\
        export function caller() -> Int throws String {\n\
        \x20 let g = thrower\n\
        \x20 g()\n\
        }\n";
    assert_clean("indirect_match", src);
}

/// A colored function-typed parameter called inside a matching-colored function
/// is legal; inside an uncolored function it is `E-THROWS-CTX`.
#[test]
fn colored_fn_param_call_respects_context() {
    let ok = "module M\n\
        export function apply(f: (Int) -> Int throws String) -> Int throws String = f(0)\n";
    assert_clean("lam_param_match", ok);

    let bad = "module M\n\
        export function apply(f: (Int) -> Int throws String) -> Int = f(0)\n";
    assert!(
        has(&codes("lam_param_uncolored", bad), "E-THROWS-CTX"),
        "calling a colored fn param in an uncolored fn must be colored"
    );
}

/// Calling an async function stored as a value yields `Promise<T>` (§5), so
/// using it where `Int` is expected is a type mismatch rather than silently
/// passing.
#[test]
fn async_fn_value_call_is_promise_typed() {
    let src = "module M\n\
        export async function af() -> Int = 0\n\
        export function caller() -> Int {\n\
        \x20 let g = af\n\
        \x20 g()\n\
        }\n";
    assert!(
        has(&codes("async_value", src), "E-TYPE-MISMATCH"),
        "an async fn value call must be Promise-typed"
    );
}

/// Array exhaustiveness must look INSIDE each length class: `[true]` present but
/// `[false]` missing is a gap, named by the witness.
#[test]
fn array_element_gap_is_reported() {
    let src = "module M\n\
        export function f(xs: Array<Bool>) -> Int = match xs {\n\
        \x20 [] => 0,\n\
        \x20 [true] => 1,\n\
        \x20 [_, _, ..] => 9,\n\
        }\n";
    assert!(
        has(&codes("arr_gap", src), "E-MATCH-EXHAUST"),
        "an element gap within a length class must be reported"
    );
}

/// The enum-element version of the same gap (`[A]` present, `[B]` missing).
#[test]
fn array_enum_element_gap_is_reported() {
    let src = "module M\n\
        export enum C { A, B }\n\
        export function f(xs: Array<C>) -> Int = match xs {\n\
        \x20 [A] => 1,\n\
        \x20 [] => 0,\n\
        \x20 [_, _, ..] => 9,\n\
        }\n";
    assert!(
        has(&codes("arr_variant_gap", src), "E-MATCH-EXHAUST"),
        "an enum-element array gap must be reported"
    );
}

/// A genuinely element-exhaustive array match passes.
#[test]
fn array_element_exhaustive_ok() {
    let src = "module M\n\
        export function f(xs: Array<Bool>) -> Int = match xs {\n\
        \x20 [] => 0,\n\
        \x20 [true] => 1,\n\
        \x20 [false] => 2,\n\
        \x20 [_, _, ..] => 9,\n\
        }\n";
    assert_clean("arr_ok", src);
}

/// Duplicate literal arms are distinguished by value: the second `0` is
/// unreachable, while a distinct literal is not.
#[test]
fn duplicate_literal_arm_is_unreachable() {
    let src = "module M\n\
        export function f(n: Int) -> Int = match n {\n\
        \x20 0 => 1,\n\
        \x20 0 => 2,\n\
        \x20 _ => 3,\n\
        }\n";
    assert!(
        has(&codes("dup_lit", src), "W-MATCH-UNREACHABLE"),
        "a repeated literal arm must warn unreachable"
    );
}

/// Distinct literal arms are each reachable.
#[test]
fn distinct_literal_arms_reachable() {
    let src = "module M\n\
        export function f(n: Int) -> Int = match n {\n\
        \x20 0 => 1,\n\
        \x20 1 => 2,\n\
        \x20 _ => 3,\n\
        }\n";
    assert!(
        !has(&codes("distinct_lit", src), "W-MATCH-UNREACHABLE"),
        "distinct literal arms must stay reachable"
    );
}

/// `await` on a concrete non-`Promise` value is `E-TYPE-MISMATCH`.
#[test]
fn await_non_promise_errors() {
    let src = "module M\n\
        export async function g() -> Int {\n\
        \x20 let x = await 5\n\
        \x20 x\n\
        }\n";
    assert!(
        has(&codes("await5", src), "E-TYPE-MISMATCH"),
        "await on a non-Promise must error"
    );
}

/// `await` on an unresolved / foreign operand stays permissive.
#[test]
fn await_unresolved_stays_clean() {
    let src = "module M\n\
        export async function g(x: Json) -> Int {\n\
        \x20 let y = await x.foo()\n\
        \x20 0\n\
        }\n";
    assert_clean("await_foreign", src);
}

// ===========================================================================
// Helpers
// ===========================================================================

/// A user-monad (`Writer`) prelude for the dictionary-path fixtures, with
/// `body` appended.
fn user_monad_prelude(body: &str) -> String {
    format!(
        "module M\n\
        import Std.Control (Monad)\n\
        export enum Writer<T> {{ W(T) }}\n\
        impl Monad<Writer<_>> {{\n\
        \x20 function pure<A>(x: A) -> Writer<A> = W(x)\n\
        \x20 function bind<A, B>(self: Writer<A>, f: (A) -> Writer<B>) -> Writer<B> = match self {{\n\
        \x20   W(x) => f(x),\n\
        \x20 }}\n\
        }}\n\
        export function tell(x: Int) -> Writer<Int> = W(x)\n\
        {body}"
    )
}

// ===========================================================================
// M11 backlog: `throws` discharge through a function-TYPE ALIAS.
// ===========================================================================

#[test]
fn trycatch_through_throwing_fn_alias_discharges() {
    // A call through a function-type alias that carries a `throws` color must
    // discharge against the enclosing catch exactly like a bare `Ty::Fn` value:
    // the alias is expanded in the callee-type path, so it is NOT `E-TRY-PURE`
    // (regression: the alias used to fall to the "not callable" path, dropping
    // the effect and spuriously firing both `E-TRY-PURE` and `E-TYPE-MISMATCH`).
    let src = "module M\n\
        type H = (Int) -> Int throws String\n\
        export function caller(g: H) -> Int {\n\
        \x20 try { g(1) } catch (e: String) { 0 }\n\
        }\n";
    assert_clean("alias_throws", src);
}

#[test]
fn trycatch_through_pure_fn_alias_is_pure() {
    // The dual: an alias to a PURE function type still counts as pure, so a
    // try/catch over a call through it fires `E-TRY-PURE` (nothing to catch).
    let src = "module M\n\
        type P = (Int) -> Int\n\
        export function caller(g: P) -> Int {\n\
        \x20 try { g(1) } catch (e: String) { 0 }\n\
        }\n";
    let cs = codes("alias_pure", src);
    assert!(has(&cs, "E-TRY-PURE"), "expected E-TRY-PURE, got {cs:?}");
    assert!(
        !has(&cs, "E-TYPE-MISMATCH"),
        "pure alias call must be callable, got {cs:?}"
    );
}
