//! M7 slice-A codegen tests: per-construct snapshots (string assertions) plus a
//! semantic harness that emits an effect-free fixture and runs it under `node`.

use std::path::PathBuf;
use std::process::Command;

use devtype_base::Interner;
use devtype_check::{analyze, check_types, Config};
use devtype_codegen::emit_module;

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

/// Write the fake `std/` support a node-run emit resolves against (PRIM model,
/// no `runtime.js`): the shared Std.Prim kernel companion plus the prelude
/// prims' owning std modules. Creates `<dir>/std/`.
fn write_std_kernel(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("std")).unwrap();
    std::fs::write(
        dir.join("std/prim.ffi.js"),
        std::fs::read_to_string(repo_root().join("compiler/std/Prim.ffi.js")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("std/console.js"),
        "export const println = (s) => () => { console.log(s); };\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("std/number.js"),
        "export const parseInt = (s) => { const n = Number(s); return Number.isInteger(n) ? { tag: \"Some\", _0: n } : { tag: \"None\" }; };\n\
         export const intToString = (n) => String(n);\n\
         export const numberToString = (n) => String(n);\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("std/option.js"),
        "export const okOr = (self, err) => (self.tag === \"Some\" ? { tag: \"Ok\", _0: self._0 } : { tag: \"Err\", _0: err });\n",
    )
    .unwrap();
}

fn hash(s: &str) -> u64 {
    let mut h = 1469598103934665603u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// Emit `module_path` (declared inside `src`) to JS, running the full pipeline
/// over the fixture + std/. Returns the emitted module string.
fn emit(name: &str, module_path: &str, src: &str) -> String {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-cg-{}-{}-{}",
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
    let mid = *a
        .graph
        .by_path
        .get(module_path)
        .unwrap_or_else(|| panic!("module `{module_path}` not found"));
    let js = emit_module(&a, &ti, &interner, mid);
    let _ = std::fs::remove_dir_all(&scratch);
    js
}

fn assert_has(js: &str, needle: &str) {
    assert!(js.contains(needle), "expected `{needle}` in:\n{js}");
}

fn assert_lacks(js: &str, needle: &str) {
    assert!(!js.contains(needle), "did not expect `{needle}` in:\n{js}");
}

/// Emit `module_path` (declared in `src`, single file `<name>.dt`), wire the
/// real runtime next to it, and run `driver` (an ES module in the same dir that
/// imports `./<name>.js`) under `node`. Returns node's stdout; panics with the
/// emitted JS on any node failure.
fn emit_and_run(name: &str, module_path: &str, src: &str, driver: &str) -> String {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-cg-run-{}-{}-{}",
        name,
        std::process::id(),
        hash(src)
    ));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();

    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let mid = *a
        .graph
        .by_path
        .get(module_path)
        .unwrap_or_else(|| panic!("module `{module_path}` not found"));
    let js = emit_module(&a, &ti, &interner, mid);

    std::fs::write(scratch.join(format!("{name}.js")), &js).unwrap();
    write_std_kernel(&scratch);
    std::fs::write(scratch.join("driver.mjs"), driver).unwrap();

    let out = Command::new("node")
        .arg(scratch.join("driver.mjs"))
        .output()
        .expect("node must be installed to run the codegen semantic harness");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        out.status.success(),
        "node run failed.\nEMITTED:\n{js}\nSTDOUT:{stdout}\nSTDERR:{stderr}"
    );
    stdout
}

/// Like [`emit_and_run`] but also materializes hand-written `std/<file>` stubs
/// (mirroring golden.rs's fake std/) so a fixture may import std modules whose
/// runtime behaviour is provided directly rather than emitted.
fn emit_and_run_with_std(
    name: &str,
    module_path: &str,
    src: &str,
    driver: &str,
    std_files: &[(&str, &str)],
) -> String {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-cg-runstd-{}-{}-{}",
        name,
        std::process::id(),
        hash(src)
    ));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("std")).unwrap();
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();

    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let mid = *a
        .graph
        .by_path
        .get(module_path)
        .unwrap_or_else(|| panic!("module `{module_path}` not found"));
    let js = emit_module(&a, &ti, &interner, mid);

    std::fs::write(scratch.join(format!("{name}.js")), &js).unwrap();
    write_std_kernel(&scratch);
    for (fname, contents) in std_files {
        std::fs::write(scratch.join("std").join(fname), contents).unwrap();
    }
    std::fs::write(scratch.join("driver.mjs"), driver).unwrap();

    let out = Command::new("node")
        .arg(scratch.join("driver.mjs"))
        .output()
        .expect("node must be installed to run the codegen semantic harness");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        out.status.success(),
        "node run failed.\nEMITTED:\n{js}\nSTDOUT:{stdout}\nSTDERR:{stderr}"
    );
    stdout
}

// ============================================================================
// Per-construct snapshots
// ============================================================================

#[test]
fn enum_tagged_constructors() {
    let js = emit(
        "Shapes",
        "Shapes",
        "module Shapes\n\
         export enum Shape {\n\
           Circle(Number),\n\
           Rect(Number, Number),\n\
           Origin,\n\
         }\n",
    );
    assert_has(&js, "const Circle = (_0) => ({ tag: \"Circle\", _0 });");
    assert_has(&js, "const Rect = (_0, _1) => ({ tag: \"Rect\", _0, _1 });");
    assert_has(&js, "const Origin = { tag: \"Origin\" };");
    assert_has(&js, "export { Circle, Rect, Origin };");
}

#[test]
fn match_flat_guardfree_uses_switch() {
    // The common flat case — guard-free, one arm per tag, irrefutable payload
    // binders — stays on the `switch (v.tag)` fast path (the golden relies on
    // this shape).
    let js = emit(
        "M",
        "M",
        "module M\n\
         enum Shape { Circle(Number), Rect(Number, Number) }\n\
         export function area(self: Shape) -> Number {\n\
           match self {\n\
             Circle(r) => 3.14159 * r * r,\n\
             Rect(w, h) => w * h,\n\
           }\n\
         }\n",
    );
    assert_has(&js, "switch (self.tag) {");
    assert_has(&js, "case \"Circle\": {");
    assert_has(&js, "const r = self._0;");
    assert_has(&js, "const w = self._0, h = self._1;");
}

#[test]
fn match_switch_with_guard_and_binders() {
    // A guard (and/or a repeated tag) disqualifies the `switch` fast path,
    // because a switch's fall-through would run the WRONG arm when a guard
    // fails. This fixture is arranged so a naive switch would fall through the
    // failed-guard `Circle` case straight into the next case body: the guarded
    // `Circle` arm is followed by a DIFFERENT tag (`Rect`) and then a `Circle`
    // fallback. Only correct sequential arm testing yields "otherCircle".
    let src = "module M\n\
         export enum Shape { Circle(Number), Rect(Number, Number) }\n\
         export function label(self: Shape) -> String {\n\
           match self {\n\
             Circle(r) if r > 0.0 => \"posCircle\",\n\
             Rect(w, h) => \"rect\",\n\
             Circle(r) => \"otherCircle\",\n\
           }\n\
         }\n";
    let js = emit("M", "M", src);
    // General path: no `switch`, sequential `if`s testing `.tag`, with the
    // payload binder bound BEFORE the guard is evaluated (per-arm block scope).
    assert_lacks(&js, "switch (");
    assert_has(&js, "if (self.tag === \"Circle\") {");
    assert_has(&js, "const r = self._0;");
    assert_has(&js, "if ((r > 0.0)) {");
    assert!(!js.contains("M7B"), "no placeholders:\n{js}");

    let driver = "import { label, Circle, Rect } from './M.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(label(Circle(2.0)), 'posCircle');\n\
       assert.equal(label(Circle(-1.0)), 'otherCircle');\n\
       assert.equal(label(Rect(3.0, 4.0)), 'rect');\n\
       console.log('OK');\n";
    let out = emit_and_run("M", "M", src, driver);
    assert!(out.contains("OK"), "{out}");
}

// ---- decision-tree lowering: the three review blockers -----------------

#[test]
fn match_guarded_variant_falls_to_correct_arm() {
    // BLOCKER 1: a guarded variant arm whose guard fails must NOT fall through
    // to a neighbouring arm of a different tag. A(-1) must reach the later
    // A-arm ("otherA"), never B.
    let src = "module G\n\
         export enum E { A(Int), B(Int) }\n\
         export function classify(e: E) -> String {\n\
           match e {\n\
             A(x) if x > 0 => \"posA\",\n\
             B(y) => \"B\",\n\
             A(x) => \"otherA\",\n\
           }\n\
         }\n";
    let driver = "import { classify, A, B } from './G.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(classify(A(-1)), 'otherA');\n\
       assert.equal(classify(A(5)), 'posA');\n\
       assert.equal(classify(B(9)), 'B');\n\
       console.log('OK');\n";
    assert!(emit_and_run("G", "G", src, driver).contains("OK"));
}

#[test]
fn match_nested_literal_payload_is_tested() {
    // BLOCKER 2: `Wrap(0)` must actually test the payload literal; Wrap(5)
    // must skip it and reach `Wrap(x) => "nonzero"`.
    let src = "module N\n\
         export enum E { Wrap(Int), Nada }\n\
         export function f(e: E) -> String {\n\
           match e {\n\
             Wrap(0) => \"zero\",\n\
             Wrap(x) => \"nonzero\",\n\
             Nada => \"nada\",\n\
           }\n\
         }\n";
    let js = emit("N", "N", src);
    assert_has(&js, "e.tag === \"Wrap\" && e._0 === 0");
    let driver = "import { f, Wrap, Nada } from './N.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(f(Wrap(5)), 'nonzero');\n\
       assert.equal(f(Wrap(0)), 'zero');\n\
       assert.equal(f(Nada), 'nada');\n\
       console.log('OK');\n";
    assert!(emit_and_run("N", "N", src, driver).contains("OK"));
}

#[test]
fn match_nested_binders_in_tuple_are_bound() {
    // BLOCKER 3: `(Some(a), b) => a + b` must bind `a` from the nested variant
    // payload (no ReferenceError), and (None, b) must fall to its own arm.
    let src = "module P\n\
         export function f(p: (Option<Int>, Int)) -> Int {\n\
           match p {\n\
             (Some(a), b) => a + b,\n\
             (None, b) => b,\n\
           }\n\
         }\n";
    let js = emit("P", "P", src);
    assert_has(&js, "const a = p[0]._0;");
    assert!(!js.contains("M7B"), "no placeholders:\n{js}");
    let driver = "import { f } from './P.js';\n\
       import assert from 'node:assert/strict';\n\
       const Some = (x) => ({ tag: 'Some', _0: x }), None = { tag: 'None' };\n\
       assert.equal(f([Some(3), 4]), 7);\n\
       assert.equal(f([None, 4]), 4);\n\
       console.log('OK');\n";
    assert!(emit_and_run("P", "P", src, driver).contains("OK"));
}

#[test]
fn match_record_subpattern() {
    let src = "module RP\n\
         export function f(p: { x: Int, y: Int }) -> Int {\n\
           match p {\n\
             { x: 0, y } => y,\n\
             { x, .. } => x,\n\
           }\n\
         }\n";
    let js = emit("RP", "RP", src);
    assert_has(&js, "p.x === 0");
    assert_has(&js, "const y = p.y;");
    assert!(!js.contains("M7B"), "no placeholders:\n{js}");
    let driver = "import { f } from './RP.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(f({ x: 0, y: 9 }), 9);\n\
       assert.equal(f({ x: 7, y: 3 }), 7);\n\
       console.log('OK');\n";
    assert!(emit_and_run("RP", "RP", src, driver).contains("OK"));
}

#[test]
fn match_array_rest_with_element_literal() {
    let src = "module AR\n\
         export function f(xs: Array<Int>) -> Int {\n\
           match xs {\n\
             [] => 0,\n\
             [1, ..] => 1,\n\
             [x, ..] => x,\n\
           }\n\
         }\n";
    let js = emit("AR", "AR", src);
    assert_has(&js, "xs.length === 0");
    assert_has(&js, "xs.length >= 1 && xs[0] === 1");
    let driver = "import { f } from './AR.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(f([]), 0);\n\
       assert.equal(f([1, 2, 3]), 1);\n\
       assert.equal(f([5, 6]), 5);\n\
       console.log('OK');\n";
    assert!(emit_and_run("AR", "AR", src, driver).contains("OK"));
}

#[test]
fn match_same_tag_multi_arm_with_guards() {
    let src = "module ST\n\
         export enum E { N(Int), Other }\n\
         export function f(e: E) -> String {\n\
           match e {\n\
             N(x) if x > 10 => \"big\",\n\
             N(x) if x > 0 => \"small\",\n\
             N(x) => \"nonpos\",\n\
             Other => \"other\",\n\
           }\n\
         }\n";
    let js = emit("ST", "ST", src);
    assert_lacks(&js, "switch (");
    let driver = "import { f, N, Other } from './ST.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(f(N(50)), 'big');\n\
       assert.equal(f(N(5)), 'small');\n\
       assert.equal(f(N(-1)), 'nonpos');\n\
       assert.equal(f(Other), 'other');\n\
       console.log('OK');\n";
    assert!(emit_and_run("ST", "ST", src, driver).contains("OK"));
}

#[test]
fn match_nested_variant_in_variant() {
    let src = "module NV\n\
         export enum E { A(Option<Int>), B }\n\
         export function f(e: E) -> Int {\n\
           match e {\n\
             A(Some(x)) => x,\n\
             A(None) => -1,\n\
             B => -2,\n\
           }\n\
         }\n";
    let js = emit("NV", "NV", src);
    assert_has(&js, "e.tag === \"A\" && e._0.tag === \"Some\"");
    assert_has(&js, "const x = e._0._0;");
    let driver = "import { f, A, B } from './NV.js';\n\
       import assert from 'node:assert/strict';\n\
       const Some = (x) => ({ tag: 'Some', _0: x }), None = { tag: 'None' };\n\
       assert.equal(f(A(Some(42))), 42);\n\
       assert.equal(f(A(None)), -1);\n\
       assert.equal(f(B), -2);\n\
       console.log('OK');\n";
    assert!(emit_and_run("NV", "NV", src, driver).contains("OK"));
}

#[test]
fn match_expression_position_iife_with_guard() {
    // A guarded match in EXPRESSION position (wrapped in an IIFE, then used in
    // arithmetic) must also route through the general path and not fall
    // through. A(-1) => 3, then + 100 = 103.
    let src = "module X\n\
         export enum E { A(Int), B(Int) }\n\
         export function classify(e: E) -> Int = (match e {\n\
           A(x) if x > 0 => 1,\n\
           B(y) => 2,\n\
           A(x) => 3,\n\
         }) + 100\n";
    let driver = "import { classify, A, B } from './X.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(classify(A(-1)), 103);\n\
       assert.equal(classify(A(5)), 101);\n\
       assert.equal(classify(B(0)), 102);\n\
       console.log('OK');\n";
    assert!(emit_and_run("X", "X", src, driver).contains("OK"));
}

#[test]
fn string_nul_before_digit_roundtrips() {
    // BLOCKER 4: `\0` before an ASCII digit must not emit a strict-mode octal
    // escape. `"x\09y"` must load and round-trip to the 4 chars x, NUL, 9, y.
    let src = "module S\n\
         export function g() -> String = \"x\\09y\"\n";
    let js = emit("S", "S", src);
    assert_lacks(&js, "\"x\\09y\"");
    let driver = "import { g } from './S.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.deepEqual([...g()].map(c => c.charCodeAt(0)), [120, 0, 57, 121]);\n\
       console.log('OK');\n";
    assert!(emit_and_run("S", "S", src, driver).contains("OK"));
}

#[test]
fn records_spread_field_access_tuples() {
    let js = emit(
        "R",
        "R",
        "module R\n\
         type P = { x: Int, y: Int }\n\
         export function mk(a: Int, b: Int) -> P = { x: a, y: b }\n\
         export function moveX(p: P, dx: Int) -> P = { ..p, x: p.x + dx }\n\
         export function pair(a: Int, b: Int) -> (Int, Int) = (a, b)\n",
    );
    assert_has(&js, "return { x: a, y: b };");
    assert_has(&js, "return { ...p, x: (p.x + dx) };");
    assert_has(&js, "return [a, b];");
}

#[test]
fn enum_record_variant_is_tagged_but_record_type_is_not() {
    let js = emit(
        "V",
        "V",
        "module V\n\
         type User = { id: Int }\n\
         enum Tree { Leaf, Node { value: Int } }\n\
         export function mkUser(i: Int) -> User = User { id: i }\n\
         export function mkNode(v: Int) -> Tree = Node { value: v }\n",
    );
    // record TYPE construction: plain object, no tag.
    assert_has(&js, "return { id: i };");
    // enum record-VARIANT construction: tagged.
    assert_has(&js, "return { tag: \"Node\", value: v };");
}

#[test]
fn interpolation_to_template_literal() {
    // Interpolation lives only in backtick templates now (revision 2026-07-08),
    // and a template emits a byte-identical JS template literal.
    let js = emit(
        "I",
        "I",
        "module I\n\
         export function greet(n: String) -> String = `hi ${n}!`\n",
    );
    assert_has(&js, "return `hi ${n}!`;");
}

#[test]
fn lambda_and_reserved_word_rename() {
    let js = emit(
        "L",
        "L",
        "module L\n\
         export function pick(class: Int) -> Int = class\n\
         export function adder() -> (Int) -> Int = (x) => x + 1\n",
    );
    // `class` is a JS reserved word -> `class$`.
    assert_has(&js, "function pick(class$)");
    assert_has(&js, "return class$;");
    assert_has(&js, "(x) => (x + 1)");
}

#[test]
fn primitive_equality_and_tail_if() {
    let js = emit(
        "E",
        "E",
        "module E\n\
         export function sign(n: Int) -> Int = if n == 0 { 0 } else { 1 }\n",
    );
    // primitive `==` -> `===`; a tail-position `if` is statement form (golden
    // `parseLevel` style), not a ternary.
    assert_has(&js, "if ((n === 0)) {");
    assert_has(&js, "return 0;");
    assert_has(&js, "return 1;");
}

#[test]
fn generic_eq_routes_through_dictionary() {
    // A bound-generic `==` (grammar revision 2026-07-08: `==` is the std `Eq`
    // operator) must NOT emit a native `===` — it threads the `Eq` dictionary,
    // exactly like any trait-method call.
    let js = emit(
        "GE",
        "GE",
        "module GE\n\
         import Std.Control (Eq)\n\
         export function same<A: Eq>(a: A, b: A) -> Bool = a == b\n\
         export function diff<A: Eq>(a: A, b: A) -> Bool = a != b\n",
    );
    assert_has(&js, "function same($Eq, a, b)");
    assert_has(&js, "$Eq.eq(a, b)");
    assert_has(&js, "(!$Eq.eq(a, b))");
    assert_lacks(&js, "a === b");
}

#[test]
fn generic_ord_routes_through_dictionary() {
    // A bound-generic comparison threads the `Ord` dictionary and compares the
    // resulting `Ordering` tag — no native `<` on an opaque generic value.
    let js = emit(
        "GO",
        "GO",
        "module GO\n\
         import Std.Control (Ord)\n\
         export function lt<A: Ord>(a: A, b: A) -> Bool = a < b\n\
         export function ge<A: Ord>(a: A, b: A) -> Bool = a >= b\n",
    );
    assert_has(&js, "function lt($Ord, a, b)");
    assert_has(&js, "($Ord.cmp(a, b).tag === \"Less\")");
    assert_has(&js, "($Ord.cmp(a, b).tag !== \"Less\")");
    assert_lacks(&js, "(a < b)");
}

#[test]
fn primitive_operators_stay_native() {
    // The seven operators on primitive/String/Array operands must emit the exact
    // native JS the old dedicated grammar levels did (goldens depend on this).
    let js = emit(
        "P",
        "P",
        "module P\n\
         export function cmp(a: Int, b: Int) -> Bool = a < b\n\
         export function le(a: Int, b: Int) -> Bool = a <= b\n\
         export function ne(a: Int, b: Int) -> Bool = a != b\n\
         export function cat(a: String, b: String) -> String = a ++ b\n\
         export function acat(a: Array<Int>, b: Array<Int>) -> Array<Int> = a ++ b\n",
    );
    assert_has(&js, "(a < b)");
    assert_has(&js, "(a <= b)");
    assert_has(&js, "(a !== b)");
    assert_has(&js, "(a + b)"); // String ++ -> native +
    assert_has(&js, "a.concat(b)"); // Array ++ -> .concat
}

#[test]
fn all_seven_operators_plus_pipe_run_identically() {
    // Behavioural gate: a program exercising all seven operators AND `|>` runs
    // under node with exactly the pre-batch semantics (the pipe splices via the
    // general hole-marker mechanism now, not a compiler special case).
    let src = "module Mix\n\
        export function addTo(n: Int, m: Int) -> Int = n + m\n\
        export function run() -> Bool {\n\
          let a = 3\n\
          let b = 4\n\
          let s = \"foo\" ++ \"bar\"\n\
          let arr = [1, 2] ++ [3]\n\
          let piped = a |> addTo(1)\n\
          (a == 3) and (a != b) and (a < b) and (a <= 3) and (b > a) and (b >= 4) and (s == \"foobar\") and (arr[2] == 3) and (piped == 4)\n\
        }\n";
    let driver = "import { run } from './Mix.js';\n\
        if (run() !== true) { console.error('run() =', run()); process.exit(1); }\n\
        console.log('ok');\n";
    let out = emit_and_run("Mix", "Mix", src, driver);
    assert_eq!(out.trim(), "ok");
    // The pipe spliced `a |> addTo(1)` into `addTo(a, 1)` (pipe-first), with no
    // `applyTo` residue.
    let js = emit("Mix", "Mix", src);
    assert_has(&js, "addTo(a, 1)");
    assert_lacks(&js, "applyTo");
}

#[test]
fn bare_pipe_emits_direct_unary_application() {
    // `a |> inc` (non-call right operand) lowers via the unary splice
    // (ruling 2026-07-08) to `inc(a)` — no `applyTo` reference is ever emitted
    // (it would be an unimported ReferenceError at runtime). Must also RUN
    // under node.
    let src = "module Pipe\n\
        export function inc(n: Int) -> Int = n + 1\n\
        export function go(a: Int) -> Int = a |> inc\n\
        export function chained(a: Int) -> Int = a |> inc |> inc\n";
    let js = emit("Pipe", "Pipe", src);
    assert_has(&js, "inc(a)");
    assert_has(&js, "inc(inc(a))");
    assert_lacks(&js, "applyTo");
    let driver = "import { go, chained } from './Pipe.js';\n\
        if (go(1) !== 2 || chained(1) !== 3) { console.error('bad', go(1), chained(1)); process.exit(1); }\n\
        console.log('ok');\n";
    let out = emit_and_run("Pipe", "Pipe", src, driver);
    assert_eq!(out.trim(), "ok");
}

#[test]
fn if_in_expression_position_is_ternary() {
    let js = emit(
        "T",
        "T",
        "module T\n\
         export function f(n: Int) -> Int = (if n == 0 { 0 } else { 1 }) + 10\n",
    );
    assert_has(&js, "((n === 0) ? 0 : 1)");
}

#[test]
fn impl_lowers_to_dictionary() {
    let js = emit(
        "D",
        "D",
        "module D\n\
         enum Shape { Circle(Number), Rect(Number, Number) }\n\
         trait Area<T> { function area(self: T) -> Number }\n\
         impl Area<Shape> {\n\
           function area(self: Shape) -> Number {\n\
             match self {\n\
               Circle(r) => 3.14159 * r * r,\n\
               Rect(w, h) => w * h,\n\
             }\n\
           }\n\
         }\n",
    );
    assert_has(&js, "const Area_Shape = {");
    assert_has(&js, "area(self) {");
    assert_has(&js, "switch (self.tag) {");
}

#[test]
fn unwrap_emits_panic_shape() {
    let js = emit(
        "U",
        "U",
        "module U\n\
         import Std.Number (parseInt)\n\
         export function forceInt(s: String) -> Int = parseInt(s)!\n",
    );
    assert_has(&js, "throw new DevTypePanic(");
    assert_has(&js, ".tag !== \"Some\"");
    assert_has(&js, "DevTypePanic");
}

#[test]
fn qmark_lowers_to_early_return() {
    // A `?` in `function -> Result` (C1) is a check-and-early-return; the
    // operand is a simple ident so it is reused rather than re-bound.
    let js = emit(
        "Q",
        "Q",
        "module Q\n\
         export function f(r: Result<Int, String>) -> Result<Int, String> {\n\
           let x = r?\n\
           Ok(x)\n\
         }\n",
    );
    assert_has(&js, "if (r.tag === \"Err\") return r;");
    assert_has(&js, "const x = r._0;");
    assert_has(&js, "return { tag: \"Ok\", _0: x };");
    assert!(
        !js.contains("M7B"),
        "no M7B placeholders should remain:\n{js}"
    );
}

#[test]
fn effect_do_block_is_one_thunk() {
    // Effect `do`: one outer thunk, `<-` binds run their effect, the trailing
    // effect is run and returned (`docs/guide/13-do-notation.md`, running effects).
    let js = emit(
        "Ef",
        "Ef",
        "module Ef\n\
         import Std.Ref (Ref)\n\
         export function go() -> Effect<Int> {\n\
           do {\n\
             let r <- Ref.new(0)\n\
             Ref.read(r)\n\
           }\n\
         }\n",
    );
    assert_has(&js, "return () => {");
    assert_has(&js, "const r = Ref.new(0)();");
    assert_has(&js, "return Ref.read(r)();");
}

#[test]
fn option_do_block_is_flat_early_return() {
    // Option `do` in tail position: flat early returns, `pure` lifts to `Some`.
    let js = emit(
        "Op",
        "Op",
        "module Op\n\
         import Std.Array (first)\n\
         export function f(xs: Array<Int>, ys: Array<Int>) -> Option<Int> {\n\
           do {\n\
             let a <- first(xs)\n\
             let b <- first(ys)\n\
             pure(a + b)\n\
           }\n\
         }\n",
    );
    assert_has(&js, "if (_r0.tag === \"None\") return _r0;");
    assert_has(&js, "return { tag: \"Some\", _0: (a + b) };");
}

// ============================================================================
// Semantic harness — emit an effect-free module and run it under node.
// ============================================================================

#[test]
fn semantic_run_under_node() {
    // Effect-free arithmetic + enums + match + records; no std imports, no
    // prelude prims, no kernel — so the module is FULLY self-contained and emits
    // with ZERO imports (the PRIM-model hello-world property).
    let src = "module Calc\n\
       export enum Shape { Circle(Number), Rect(Number, Number) }\n\
       export function area(s: Shape) -> Number {\n\
         match s {\n\
           Circle(r) => 3 * r * r,\n\
           Rect(w, h) => w * h,\n\
         }\n\
       }\n\
       export function classify(n: Int) -> String =\n\
         if n == 0 { \"zero\" } else { \"nonzero\" }\n";

    let scratch = std::env::temp_dir().join(format!(
        "devtype-cg-node-{}-{}",
        std::process::id(),
        hash(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join("Calc.dt"), src).unwrap();

    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let mid = *a.graph.by_path.get("Calc").unwrap();
    let js = emit_module(&a, &ti, &interner, mid);

    // A self-contained module has NO imports at all (no runtime, no std).
    assert_lacks(&js, "import ");
    std::fs::write(scratch.join("Calc.js"), &js).unwrap();
    let driver = "import { area, classify, Circle, Rect } from './Calc.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(area(Circle(2)), 12);\n\
       assert.equal(area(Rect(3, 4)), 12);\n\
       assert.equal(classify(0), 'zero');\n\
       assert.equal(classify(5), 'nonzero');\n\
       assert.deepEqual(Circle(2), { tag: 'Circle', _0: 2 });\n\
       console.log('OK');\n";
    std::fs::write(scratch.join("driver.mjs"), driver).unwrap();

    let out = Command::new("node")
        .arg(scratch.join("driver.mjs"))
        .output()
        .expect("node must be installed to run the codegen semantic harness");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        out.status.success() && stdout.contains("OK"),
        "node run failed.\nEMITTED:\n{js}\nSTDOUT:{stdout}\nSTDERR:{stderr}"
    );
}

// ============================================================================
// Backtick templates & try/catch (revision 2026-07-08)
// ============================================================================

#[test]
fn template_emits_byte_identical_js_literal() {
    // A backtick template lowers to a byte-identical JS template literal, with
    // the interpolated expression compiled inside `${}`.
    let js = emit(
        "T",
        "T",
        "module T\n\
         export function greet(name: String) -> String = `hi ${name}!`\n",
    );
    assert_has(&js, "`hi ${name}!`");
}

#[test]
fn template_plain_emits_backticks() {
    let js = emit(
        "TP",
        "TP",
        "module TP\n\
         export function lit() -> String = `abc`\n",
    );
    assert_has(&js, "`abc`");
}

#[test]
fn trycatch_emits_native_try_catch_with_guard() {
    let js = emit(
        "TC",
        "TC",
        "module TC\n\
         import Std.Exception (throw)\n\
         export function thrower() -> Int throws String = throw(\"x\")\n\
         export function safe() -> Int {\n\
         \x20 try {\n\
         \x20   thrower()\n\
         \x20 } catch (e: String) {\n\
         \x20   0\n\
         \x20 }\n\
         }\n",
    );
    assert_has(&js, "try {");
    assert_has(&js, "} catch (");
    assert_has(&js, "instanceof DevTypeRaise))");
    assert_has(&js, ".value;");
}

#[test]
fn trycatch_runs_catches_typed_channel_but_not_panic() {
    // Behavioral: the typed `throws` channel is caught (and the catch binder
    // sees the typed value); a `!` panic inside the try block is NOT caught (it
    // flies past the DevTypeRaise guard). A hand-written `std/exception.js` (like
    // golden.rs's fake std) provides `throw$` as the §2 `throw new DevTypeRaise(e)`.
    let src = "module TCR\n\
         import Std.Exception (throw)\n\
         export function thrower(b: Bool) -> Int throws String {\n\
         \x20 if b {\n\
         \x20   throw(\"boom\")\n\
         \x20 } else {\n\
         \x20   0\n\
         \x20 }\n\
         }\n\
         export function safe(b: Bool) -> String {\n\
         \x20 try {\n\
         \x20   let _n: Int = thrower(b)\n\
         \x20   \"ok\"\n\
         \x20 } catch (e: String) {\n\
         \x20   e\n\
         \x20 }\n\
         }\n\
         export function panicky() -> Int {\n\
         \x20 try {\n\
         \x20   let first: Int = thrower(false)\n\
         \x20   let n: Option<Int> = None\n\
         \x20   first + n!\n\
         \x20 } catch (e: String) {\n\
         \x20   99\n\
         \x20 }\n\
         }\n";
    let driver = "import { safe, panicky } from './TCR.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(safe(false), 'ok');\n\
       assert.equal(safe(true), 'boom');\n\
       assert.throws(() => panicky());\n\
       console.log('OK');\n";
    let exception_js = "import { DevTypeRaise } from \"./prim.ffi.js\";\n\
       export const throw$ = (e) => { throw new DevTypeRaise(e); };\n";
    assert!(
        emit_and_run_with_std("TCR", "TCR", src, driver, &[("exception.js", exception_js)])
            .contains("OK")
    );
}

#[test]
fn trycatch_runs_catches_awaited_async_rejection() {
    // Behavioral: an async-`throws` rejection awaited INSIDE a try block lands
    // in the catch as the typed value (the rejection arrives as a thrown
    // DevTypeRaise at the `await`, and the native fence routes it); the success
    // path passes the plain payload through.
    let src = "module ATC\n\
         import Std.Exception (throw)\n\
         export async function fetchN(b: Bool) -> Int throws String {\n\
         \x20 if b {\n\
         \x20   throw(\"rejected\")\n\
         \x20 } else {\n\
         \x20   7\n\
         \x20 }\n\
         }\n\
         export async function safe(b: Bool) -> String {\n\
         \x20 try {\n\
         \x20   let n = await fetchN(b)\n\
         \x20   \"ok\"\n\
         \x20 } catch (e: String) {\n\
         \x20   e\n\
         \x20 }\n\
         }\n";
    let driver = "import { safe } from './ATC.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(await safe(false), 'ok');\n\
       assert.equal(await safe(true), 'rejected');\n\
       console.log('OK');\n";
    let exception_js = "import { DevTypeRaise } from \"./prim.ffi.js\";\n\
       export const throw$ = (e) => { throw new DevTypeRaise(e); };\n";
    assert!(
        emit_and_run_with_std("ATC", "ATC", src, driver, &[("exception.js", exception_js)])
            .contains("OK")
    );
}

#[test]
fn trycatch_runs_qmark_err_lands_in_catch() {
    // Behavioral (C9 catch-frame form): a `?` inside a try block in an
    // uncolored function lowers to unwrap-or-throw — the Ok path unwraps, the
    // Err path throws DevTypeRaise(err) which the enclosing catch receives.
    let src = "module QTC\n\
         export function may(b: Bool) -> Result<Int, String> {\n\
         \x20 if b {\n\
         \x20   Err(\"nope\")\n\
         \x20 } else {\n\
         \x20   Ok(5)\n\
         \x20 }\n\
         }\n\
         export function run(b: Bool) -> String {\n\
         \x20 try {\n\
         \x20   let _n: Int = may(b)?\n\
         \x20   \"ok\"\n\
         \x20 } catch (e: String) {\n\
         \x20   e\n\
         \x20 }\n\
         }\n";
    let driver = "import { run } from './QTC.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(run(false), 'ok');\n\
       assert.equal(run(true), 'nope');\n\
       console.log('OK');\n";
    assert!(emit_and_run("QTC", "QTC", src, driver).contains("OK"));
}

// The `@devtype/runtime` package (and its standalone `node --test` suite) is gone
// (PRIM model): the kernel now lives in `compiler/std/Prim.ffi.js` and is
// exercised behaviorally by the try/catch, `!`-panic, and Geo-firewall node
// runs above (DevTypeRaise / DevTypePanic / normalizeRaise all cross real node).

// ===========================================================================
// `for` comprehension (revision 2026-07-09) + Effect sequencing
// ===========================================================================

/// A `for` comprehension lowers to a source-mirroring `.map` and runs.
#[test]
fn for_comprehension_lowers_to_map_and_runs() {
    let src = "module FC\n\
        export function doubled(xs: Array<Int>) -> Array<Int> {\n\
        \x20 for n in xs {\n\
        \x20   n * 2\n\
        \x20 }\n\
        }\n";
    let js = emit("FC", "FC", src);
    // Source-mirroring `.map`; the body is defensively parenthesized.
    assert_has(&js, "xs.map((n) =>");
    assert_has(&js, "n * 2");
    let driver = "import { doubled } from './FC.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.deepEqual(doubled([1, 2, 3]), [2, 4, 6]);\n\
       console.log('OK');\n";
    assert!(emit_and_run("FC", "FC", src, driver).contains("OK"));
}

/// `for` over effects COLLECTS an `Array<Effect<Unit>>` (runs nothing); a
/// `|> sequenceAll` then runs them in order. Behavioral node check.
#[test]
fn for_over_effects_sequenced_with_sequence_all_runs() {
    let src = "module SEQ\n\
        import Std.Ref (Ref)\n\
        import Std.Effect (sequenceAll)\n\
        export function sumInto(xs: Array<Int>) -> Effect<Int> {\n\
        \x20 do {\n\
        \x20   let acc <- Ref.new(0)\n\
        \x20   for x in xs {\n\
        \x20     Ref.modify(acc, (n) => n + x)\n\
        \x20   } |> sequenceAll\n\
        \x20   Ref.read(acc)\n\
        \x20 }\n\
        }\n";
    let js = emit("SEQ", "SEQ", src);
    // The comprehension collects; sequenceAll runs the collection.
    assert_has(&js, "sequenceAll(xs.map((x) =>");
    let ref_js = "export const Ref = {\n\
         new: (v) => () => ({ value: v }),\n\
         read: (r) => () => r.value,\n\
         modify: (r, f) => () => { r.value = f(r.value); },\n\
       };\n";
    let effect_js =
        "export const sequenceAll = (effects) => () => { for (const e of effects) e(); };\n";
    let driver = "import { sumInto } from './SEQ.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(sumInto([1, 2, 3, 4])(), 10);\n\
       console.log('OK');\n";
    assert!(emit_and_run_with_std(
        "SEQ",
        "SEQ",
        src,
        driver,
        &[("ref.js", ref_js), ("effect.js", effect_js)]
    )
    .contains("OK"));
}

// ===========================================================================
// Bug (a): functional record update keeps the base fields
// ===========================================================================

#[test]
fn functional_record_update_keeps_base_fields_and_runs() {
    // `{ ..u, name: x }` types as the base record with `name` replaced (not just
    // `{ name }`), and the emitted `{ ...u, name: x }` preserves the base fields.
    let src = "module RU\n\
        export type User = { id: Int, name: String }\n\
        export function rename(u: User, x: String) -> User {\n\
        \x20 { ..u, name: x }\n\
        }\n\
        export function idOf(u: User) -> Int = u.id\n";
    let js = emit("RU", "RU", src);
    assert_has(&js, "...u");
    assert_has(&js, "name: x");
    let driver = "import { rename, idOf } from './RU.js';\n\
       import assert from 'node:assert/strict';\n\
       const u = { id: 7, name: 'a' };\n\
       const v = rename(u, 'b');\n\
       assert.equal(v.id, 7);\n\
       assert.equal(v.name, 'b');\n\
       assert.equal(idOf(v), 7);\n\
       console.log('OK');\n";
    assert!(emit_and_run("RU", "RU", src, driver).contains("OK"));
}

// ===========================================================================
// Bug (c): a prelude value used without an explicit import still emits its
// std import (no runtime ReferenceError).
// ===========================================================================

#[test]
fn prelude_value_without_import_emits_std_import_and_runs() {
    // `applyTo` (a prelude value from Std.Function) is referenced with NO source
    // import; its import must be synthesized from its owning std module so the
    // program runs (a bare `|>` would be reassociated away by the fixity pass, so
    // reference `applyTo` directly to keep it live to codegen).
    let src = "module PU\n\
        export function twice(x: Int) -> Int = x + x\n\
        export function piped(x: Int) -> Int = applyTo(x, twice)\n";
    let js = emit("PU", "PU", src);
    assert_has(&js, "import { applyTo } from \"./std/function.js\";");
    let function_js = "export const applyTo = (x, f) => f(x);\n";
    let driver = "import { piped } from './PU.js';\n\
       import assert from 'node:assert/strict';\n\
       assert.equal(piped(21), 42);\n\
       console.log('OK');\n";
    assert!(
        emit_and_run_with_std("PU", "PU", src, driver, &[("function.js", function_js)])
            .contains("OK")
    );
}

// ===========================================================================
// Bug (d): an Effect-returning function with a plain-block body RUNS its
// trailing effect (both the do-form and the plain-block form).
// ===========================================================================

#[test]
fn effect_plain_block_body_runs_trailing_effect() {
    // `function main() -> Effect<Unit> { println(msg) }` — the trailing effect
    // is the program: it must be RUN when the thunk is forced, not just built.
    let src = "module EB\n\
        export function viaBlock(s: String) -> Effect<Unit> {\n\
        \x20 println(s)\n\
        }\n\
        export function viaDo(s: String) -> Effect<Unit> {\n\
        \x20 do {\n\
        \x20   println(s)\n\
        \x20 }\n\
        }\n";
    let js = emit("EB", "EB", src);
    // The plain-block form must call the trailing effect thunk (not leave it un-run).
    assert_has(&js, "return println(s)();");
    let driver = "import { viaBlock, viaDo } from './EB.js';\n\
       import assert from 'node:assert/strict';\n\
       let seen = [];\n\
       const orig = console.log;\n\
       console.log = (x) => seen.push(x);\n\
       viaBlock('a')();\n\
       viaDo('b')();\n\
       console.log = orig;\n\
       assert.deepEqual(seen, ['a', 'b']);\n\
       console.log('OK');\n";
    assert!(emit_and_run("EB", "EB", src, driver).contains("OK"));
}
