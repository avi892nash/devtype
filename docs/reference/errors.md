# Diagnostics reference

Every diagnostic code the DevType compiler can emit. Codes are stable strings:
`E-` prefixes an error (fails the build), `W-` a warning (the program is still
well-formed). This is the index to google when a code shows up in your terminal.

[← back to the docs index](../index.md)

Diagnostics render with the code, a message, and a source span:

```
error[E-TYPE-MISMATCH]: expected `String`, found `Int`
  --> src/App.dt:4:11
   |
 4 |   println(42)
   |           ^^
```

## Parsing and matching

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-PARSE` | error | The generic parse-error family: the token stream does not match the grammar. |
| `E-MATCH-EXHAUST` | error | A `match` does not cover every case; the message names a missing witness. |
| `W-MATCH-UNREACHABLE` | warning | A `match` arm is already covered by earlier arms and can never run. |

```devtype
// E-MATCH-EXHAUST — the `None` case is missing:
match opt {
  Some(x) => x,
}
```

## Types and bodies

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-TYPE-MISMATCH` | error | Two incompatible types met — a bad argument, return value, `if` branch, array element, record field, interpolation part, arithmetic operand, generic instantiation, or pattern. |
| `E-ARITY` | error | Wrong number of arguments to a call/constructor, or wrong number of fields bound in a variant pattern. |
| `E-NO-INSTANCE` | error | A required trait instance is missing (`==` needs `Eq`, `<` needs `Ord`, or a `T: Trait` bound is unsatisfied). |
| `E-UNKNOWN-FIELD` | error | A `.field` access names no field of the value's type. (`.m(args)` is field access, not a method call — there is no UFCS.) |
| `E-LAMBDA-INFER` | error | A lambda parameter's type cannot be inferred — there is no expected function type at that position. Annotate it. |
| `E-PRIVATE-FIELD` | error | Cross-module access of a record field that is not `export`ed. |

```devtype
// E-TYPE-MISMATCH — no implicit Int/Number mixing:
let x: Number = 1        // 1 is Int; write 1.0
// E-NO-INSTANCE — comparing a type with no Ord instance:
if myWidget < other { ... }
```

## Effects, `?`, `throws`, and `do`

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-THROWS-CTX` | error | A `throws E` function is called where the caller neither shares the color nor sits inside a matching `try` block. |
| `E-TRY-PURE` | error | A `try { … } catch` whose body contains no throwing call — there is nothing to discharge. |
| `E-CATCH-TYPE` | error | The `catch (e: T)` type does not equal the error type thrown inside the `try` block (after alias expansion; no widening). |
| `E-QMARK-CTX` | error | `?` used where no propagation context admits it (a pure function of the wrong return type, a user-monad `do` block, module top level, …). |
| `E-QMARK-TYPE` | error | The `?` context matches, but the operand's type does not fit it (e.g. `Option?` in a `Result` context). |
| `E-DO-AMBIG` | error | A `do` block's monad type cannot be determined; add an annotation. |
| `E-PURE-AMBIG` | error | `pure(e)` used where its target monad cannot be inferred. |
| `E-NO-MONAD` | error | No `Monad` instance for the head constructor of a `do` block. |

```devtype
// E-THROWS-CTX — calling a colored function from an uncolored one:
function f(u: Unknown) -> Int = decodeIt(u)   // decodeIt : ... throws E
```

## Kinds (HKT-lite)

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-KIND-ARITY` | error | A constructor parameter is applied with the wrong number of holes. |
| `E-KIND-UNAPPLIED` | error | A higher-kinded constructor parameter is used bare in type position (must be fully applied, e.g. `M<T>`). |
| `E-KIND-BOUND` | error | A trait bound placed on a constructor parameter (not allowed). |
| `E-KIND-NEST` | error | An illegally nested hole in an impl head, e.g. `Monad<Result<Option<_>, E>>` (emitted by the parser — `_` cannot occur inside a `Type`). |

## Coherence and deriving

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-COHERENCE-DUP` | error | Two instances resolve to the same `(trait, head)` pair — including a `derive` plus a hand-written impl. |
| `E-COHERENCE-HEAD` | error | An instance head is non-nominal (a tuple, record, or function type). Name the type first. |
| `E-DERIVE-ORPHAN` | error | A `derive impl` for a type defined outside the current module. It must live in the type's defining module. |
| `E-DERIVE-UNSUPPORTED` | error | `derive` for a trait outside the curated set (`Eq`, `Ord`, `Show`, `Hash`, `Encode`, `Decode`). |
| `E-DERIVE-FIELD` | error | A derived instance needs an instance for a field/payload type that is missing; the message names the field and the missing instance. |

## Operators

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-OP-UNKNOWN` | error | An operator symbol with no declared fixity in scope. |
| `E-OP-ASSOC` | error | Conflicting same-precedence operators mixed without parentheses (includes equality/comparison chains like `a == b == c`). |
| `E-OP-RESERVED` | error | A user `FixityDecl` tries to alias one of the reserved glyphs `== != < <= > >= ++`, which only the standard library may define. |
| `E-OP-DUP` | error | Two `FixityDecl`s in one module alias the same operator symbol. |

## Modules and bundling

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-SEALED-IMPORT` | error | Importing a module strictly under a sealed facade from outside the subtree (static or `import(P)`). Reach it through the facade. |
| `E-MOD-DUP` | error | A module-block name collides with a same-path child file. |
| `E-PRIVATE-LEAK` | error | An exported signature names a type that is not itself reachable by importers — export the type too. |
| `E-INIT-CYCLE` | error | A module-scope `let` initializer reads across modules in a cycle (a JS temporal-dead-zone read). Break it with `import(P)`. |
| `E-CHUNK-CONFLICT` | error | Split points with the same name disagree on their `groups` key. |
| `W-CHUNK-GROUP-UNKNOWN` | warning | A `splitting.groups` entry names a module path that matches no discovered module; the entry is ignored. |
| `E-FFI-NESTED` | error | A `foreign` member declared in a non-primary module block — companions are a per-file contract. |

```devtype
// E-PRIVATE-LEAK — the error enum must be exported too:
enum MyErr { Bad }
export function run() -> Result<Int, MyErr> { ... }   // MyErr is private
```

## Foreign functions (FFI)

Errors:

| Code | Sev | Meaning |
| --- | --- | --- |
| `E-FFI-MISSING` | error | A declared `foreign` member has no matching companion export (with a nearest-name suggestion). |
| `E-FFI-NOFILE` | error | A module declares `foreign` value members but no companion `.ffi.js` file exists. |
| `E-FFI-PARSE` | error | The companion does not parse as an ES module. |
| `E-FFI-TOPLEVEL` | error | The companion's top level is not declarations-only (it runs code at chunk load). |
| `E-FFI-TLA` | error | Top-level `await` in a companion — it makes the whole chunk async. No opt-out. |
| `E-FFI-OPTOUT` | error | The unsafe-top-level opt-out is half-applied: the `devtype.json` entry and the in-file pragma must both be present. |
| `E-FFI-CJS` | error | `require` / `module.exports` / `exports.x` in a companion — companions are ES modules. |
| `E-FFI-DEFAULT` | error | `export default` in a companion — foreign members are named. |
| `E-FFI-EXPORT-STAR` | error | `export * from "…"` in a companion — the export set must be syntactically enumerable. |
| `E-FFI-REEXPORT-BARE` | error | Re-export directly from a bare npm specifier — pass it through a shim you wrote. |
| `E-FFI-IMPORT-DEVTYPE` | error | A companion imports a DevType module's emitted output — data flows in via arguments, never back via imports. |
| `E-FFI-CROSS-COMPANION` | error | A companion imports another module's companion — share via a plain relative helper `.js`. |
| `E-FFI-BOUND` | error | A trait bound on a foreign generic — bounds would leak the dictionary ABI into hand-written JS. |
| `E-FFI-ROW` | error | A row-tail record type in a foreign signature — no stable JS shape. |
| `E-FFI-EXCEPT-SHAPE` | error | A custom error type in a fallibility shape's error slot — the firewall only produces `JsError`. Convert with `mapErr`. |

Warnings:

| Code | Sev | Meaning |
| --- | --- | --- |
| `W-FFI-EXTRA` | warning | A companion export not declared `foreign` (usually an accidental helper). Severity configurable via `ffi.extraExports`. |
| `W-FFI-ORPHAN` | warning | A companion file exists but the module declares no foreign members; the file is ignored and not bundled. |
| `W-FFI-ARITY` | warning | A companion export syntactically declares more parameters than the DevType arity (best-effort; suppressed under rest/default params). |
| `W-FFI-REL-DYNIMPORT` | warning | A relative dynamic `import()` inside a companion body — a chunked file cannot rebase it. |
| `W-FFI-EVAL` | warning | `eval` / `Function` / `with` found — member-level tree-shaking is disabled for that file. |
| `W-FFI-GENERIC-RETURN` | warning | A foreign function returns a bare type variable — the unpluggable null hole. Return `Option<t>` instead. |
| `W-FFI-PHANTOM` | warning | A type variable appears only in return position — unimplementable except by coercion. |

## Notes

- Severity is authored per code and always agrees with the `E-`/`W-` prefix.
- Most codes are assigned by the language spec; a small family (`E-PARSE`,
  `E-MATCH-EXHAUST`, `W-MATCH-UNREACHABLE`, and the body-type-checking codes such
  as `E-TYPE-MISMATCH`) are documented compiler extensions the spec describes but
  assigns no code to.

See also: [typed exceptions](../guide/10-typed-exceptions.md) for the `throws`
codes, [traits](../guide/05-traits-and-impls.md) for coherence/derive,
[FFI](../guide/16-ffi.md) for the foreign codes, and
[operators](../guide/07-operators-and-pipe.md) for the operator codes.
