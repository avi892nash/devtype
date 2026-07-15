# Syntax reference

Terse, authoritative surface reference. The normative grammar is
[`grammar/flint.ebnf`](../../grammar/flint.ebnf); this page tabulates it. For
prose and worked examples, follow the per-topic links into the
[guide](../guide/01-values-and-types.md). Design history lives in
[`DECISIONS.md`](../DECISIONS.md), never in this page.

- Landing: [`../index.md`](../index.md)
- Emitted JS shapes: [`./js-output.md`](./js-output.md)
- Std surface: [`./std.md`](./std.md)

A `.flint` file is one module (`Module = "module" ModulePath Newline+ Import*
Declaration*`) plus any nested module blocks. There are no top-level statements,
so loading a module binds names and evaluates nothing.

## Keywords

**Reserved (33)** — never usable as identifiers:

| | | | | |
| --- | --- | --- | --- | --- |
| `module` | `import` | `as` | `type` | `enum` |
| `trait` | `impl` | `function` | `foreign` | `async` |
| `throws` | `try` | `catch` | `let` | `return` |
| `for` | `in` | `if` | `else` | `match` |
| `do` | `await` | `derive` | `and` | `or` |
| `not` | `true` | `false` | `pure` | `export` |
| `infixl` | `infixr` | `infix` | | |

**Contextual (2)** — reserved only inside their own form, ordinary identifiers
elsewhere: `from` (in `export … from P`), `with` (in `import … with { … }`).

`pure` is additionally legal as a *method name* in trait/impl declaration
position only (so `Monad` can name its injection `pure`); it never parses as a
postfix `.pure`. A backend identifier that collides with a JS reserved word is
`$`-suffixed on emit (`class` → `class$`); source and `.fli` names are
untouched.

## Identifiers and case

Case is significant everywhere.

| Form | Grammar | Denotes |
| --- | --- | --- |
| `Upper` | `UpperLetter (Letter\|Digit\|"_")*` | types, constructors, enum variants, module segments |
| `lower` | `(LowerLetter\|"_")(Letter\|Digit\|"_")+ \| LowerLetter` | values, functions, params, fields; **type variable** in type position |
| `_` | lone underscore | wildcard token (pattern / lambda param / impl-arg hole) — never an identifier |
| `_x` | underscore-led | ordinary identifier (conventionally "deliberately unused") |

A lowercase identifier in type position is a type variable (`function id(x: a)
-> a`). See [values & types](../guide/01-values-and-types.md).

## Literals

| Kind | Forms | Notes |
| --- | --- | --- |
| `Int` | `42`, `0` | `Digit+`; safe integer. `Int / Int` is integer division |
| `Number` | `3.14`, `6.02e23`, `1.0E-9` | `Digit+ "." Digit+ (("e"\|"E")("+"\|"-")? Digit+)?`; f64. Never mixes with `Int` |
| `String` | `"hi"` | **no interpolation**; a literal `${` needs no escape |
| `Template` | `` `hi ${name}` `` | interpolates `${expr}`; emitted **byte-identical** to source |
| `Char` | `'a'` | one Unicode scalar |
| `Bool` | `true`, `false` | |
| `Unit` | `()` | the empty value; erases to `undefined` |

**Escapes** (shared by String/Char/Template): `\n \r \t \0 \\ \" \' \` \$
\u{H+}` (1–6 hex digits, a valid scalar). `\$` suppresses interpolation in
**templates only** — plain strings have no `\$` escape. See
[strings & templates](../guide/08-strings-and-templates.md).

## Comments

```flint
// line comment — runs to end of line
/* block comment /* nests */ still open */
```

Comments win over operator munch: `//` and `/*` begin a comment even mid-run, so
`a+//x` lexes as `a`, `+`, comment. No user operator may contain `//` or `/*`.

## Newlines, continuation, trailing commas

Flint is **newline-significant** at statement/declaration level; there are no
semicolons. Indentation is not significant — braces delimit blocks.

**Line-continuation rule.** An expression continues onto a new line **only**
when the new line begins with a *user* `OpSym` (pipeline style):

```flint
xs
  |> filter(isEven)
  |> fold(0, add)
```

A built-in operator or operand starting a line **never** continues the previous
expression — `-g(y)` on a fresh line is a new statement, not a subtraction.
Postfix `?` `!` `(` `.` `[` likewise never attach across a newline. (A line that
*ends* mid-production — trailing `+`, open delimiter — continues naturally.)

**Trailing commas** are permitted in every braced/bracketed comma list (enum
variants, record types/exprs/patterns, arrays, call args, params, import/export
items, match arms) — **except tuples**, which require arity ≥ 2 and no trailing
comma (`(a,)` is a parse error, not a 1-tuple).

## Operators

Arithmetic `+ - * / %` are **built-in** and numeric-only (`Int` with `Int`,
`Number` with `Number`; they never mix; `Int / Int` is integer division). The
seven glyphs `== != < <= > >= ++` are **std library operators** — fixity aliases
backed by traits — reserved for std (a user `FixityDecl` aliasing one is
`E-OP-RESERVED`). `and`/`or`/`not` are boolean operators (words). `|>` is the
prelude pipe.

| Op | Backing | JS lowering |
| --- | --- | --- |
| `+ - * / %` | built-in, numeric | `+ - * / %` (`Int/Int` truncates) |
| `==` `!=` | `Eq` (`eq`/`notEq`) | `===`/`!==` for primitives; the instance dictionary (`Eq_Point.eq(a,b)`) for nominal |
| `<` `<=` `>` `>=` | `Ord` (`lt`/`le`/`gt`/`ge` → `Ordering`) | comparison via the coherent `Ord` instance |
| `++` | `Semigroup` (`append`) | `a + b` (String) / `a.concat(b)` (Array) |
| `and` `or` `not` | built-in boolean | `&&` `\|\|` `!` |
| `\|>` | `Std.Function.applyTo`, hole-marker | inlined; splices left operand as first arg |
| `-` `not` (prefix) | built-in unary | `-x` / `!x` |

At most **one** prefix operator per operand: `- -x` and `not not x` are parse
errors — write `-(-x)`, `not (not x)`. See
[operators & pipe](../guide/07-operators-and-pipe.md).

### Fixity declarations

Operators are library aliases, not grammar. `FixityDecl = ("infixl" \|
"infixr" \| "infix") IntLit FixityTarget "as" OpSym`. The `IntLit` is the
precedence, parse-enforced to 0–9.

```flint
export infix  4 eq       as ==          // plain alias: a == b → eq(a, b)
export infixr 6 append   as ++
export infixl 1 applyTo(_, ...) as |>   // hole-marker: see below
```

Two forms:

- **Plain alias** (`Ident`): `a OP b` rewrites to `f(a, b)` — binary
  application. The aliased function must be binary.
- **Hole-marker** (`Ident (_, ...)`): the `(_, ...)` states where the left
  operand lands. When the right operand is a call `f(x, y)`, the left splices as
  its first argument — `a |> f(x, y)` → `f(a, x, y)`; when the right operand is
  *not* a call, the splice is unary — `a |> f` → `f(a)`. The named target
  (`applyTo`) is nominal only (signature, `.fli`, docs); **no** call to it is
  emitted. This is general machinery — any operator may use it; the compiler has
  no per-`DefId` special case.

Duplicate fixity declarations for one glyph in a module are an error.

### Precedence

Bands loosest → tightest (each binds tighter than the one above):

| Band | Members | Assoc | Slot |
| --- | --- | --- | --- |
| logical or | `or` | left | — |
| logical and | `and` | left | — |
| user operators | `\|>`, `==` `!=`, `<` `<=` `>` `>=`, `++`, any user glyph | by declared fixity | precedence 0–9 among themselves |
| additive | `+` `-` | left | — |
| multiplicative | `*` `/` `%` | left | — |
| unary | prefix `-`, `not` | — | — |
| postfix | `?` `!` `(…)` `.field` `[i]` | — | — |

`and`/`or` bind **looser** than every user operator; arithmetic binds
**tighter**. So `a + 1 == b * 2` is `(a + 1) == (b * 2)`, and `a == b and c ==
d` is `(a == b) and (c == d)`. Within the user-operator band the declared
precedence digit orders operators among themselves:

| Op | Precedence | Associativity |
| --- | --- | --- |
| `\|>` | 1 | `infixl` (left) |
| `==` `!=` | 4 | `infix` (non-assoc) |
| `<` `<=` `>` `>=` | 5 | `infix` (non-assoc) |
| `++` | 6 | `infixr` (right) |

Equality and comparison are **non-associative**: a chain like `a == b == c` or
`a < b < c` is `E-OP-ASSOC`. User operators parse flat at the `OpExpr` level and
are re-associated afterward by the fixities in scope (per-module,
per-declaration); an unknown glyph is `E-OP-UNKNOWN`, conflicting
same-precedence mixing is `E-OP-ASSOC` (transitive — it fires even when the
offending operators become adjacent only after tighter operators reduce).

`Upper <` in expression position **always** commits to type arguments; to
compare against a bare constructor, parenthesize: `(Max) < count`.

## Declarations

`Declaration = ExportDecl | Visibility? DeclBody`; `Visibility = "export"`
(module-private by default). `DeclBody` is one of:

| Form | Grammar sketch |
| --- | --- |
| Type alias | `type Upper Generics? = Type` |
| Record | `type Upper Generics? = { field: Type, … }` |
| Enum | `enum Upper Generics? { Variant, … }` |
| Trait | `trait Upper TraitGenerics? { TraitItem* }` |
| Impl | `impl Generics? Upper < ImplTarget > { ImplFn* }` |
| Function | `async? function Ident Generics? ( Params? ) -> Type Throws? FnBody` |
| Let (module) | `let Ident : Type = Expr` (annotation + single name **mandatory**) |
| Foreign | `foreign ( ForeignFn \| ForeignLet \| ForeignType )` |
| Derive | `derive impl Upper < Upper >` |
| Fixity | `("infixl"\|"infixr"\|"infix") IntLit FixityTarget as OpSym` |
| Module block | `module Upper { Declaration* }` |
| Re-export | `export { … } from P` / `export * from P` / `export { … }` |

`export impl` and `export derive` are compile errors (instance visibility is
derived from the trait/head type). See [modules](../guide/15-modules.md).

### Functions

```flint
function area(w: Number, h: Number) -> Number { w * h }   // block body
function double(x: Int) -> Int = x * 2                     // = expr body
async function fetch(id: Int) -> User { ... }
function fallible(s: String) -> Json throws JsError { ... }
```

Every parameter type and the return type are mandatory. `FnBody` is a `Block` or
`= Expr`. `return` exists but idiomatic code uses the trailing expression.
Generics carry optional bounds: `<T: Show>`, multiple with `+`: `<T: Eq +
Hash>`. `throws E` colors the function like `async` (see
[typed exceptions](../guide/10-typed-exceptions.md)). Constructor-kind params
(`M<_>`) are legal **only** in trait heads — `function f<M<_>>(…)` is a syntax
error. See [functions](../guide/02-functions.md),
[generics](../guide/06-generics.md).

### Records, enums, tuples, arrays

```flint
type Point = { x: Number, y: Number }              // closed record type
enum Shape { Circle(Number), Rect(Number, Number), Named { label: String } }
enum Tree<T> { Leaf, Node { value: T, left: Tree<T>, right: Tree<T> } }
```

Records are **closed** — no row tail. Construction with a named type opens the
brace on the **same line** as the type name and is **not** allowed in an
`if`/`match`/`for` header (parenthesize there):

```flint
let u = User { id: 1, name, email: None }   // { name } = { name: name }
let v = { ..u, name: "grace" }              // functional update: one spread, leading only
let p = (1, "one")                          // tuple, arity ≥ 2, no trailing comma
let xs = [1, 2, 3]                          // array
```

> **Status:** the current checker mis-types spread updates (`{ ..u, … }`); a fix
> is scheduled.

Field access is `p.x` (record **field** access only — no UFCS; a field holding a
function is called with ordinary `()`). See
[records & tuples](../guide/03-records-and-tuples.md),
[enums & matching](../guide/04-enums-and-matching.md).

### Traits, impls, derive

```flint
trait Show<T> { function show(self: T) -> String }
impl Show<Int> { function show(self: Int) -> String = intToString(self) }

trait Monad<M<_>> {                        // constructor param — trait head only
  function bind<A, B>(self: M<A>, f: (A) -> M<B>) -> M<B>
  function pure<A>(a: A) -> M<A>
}
impl Monad<Option<_>> { ... }              // `_` hole — impl head only
impl<E> Monad<Result<_, E>> { ... }

derive impl Eq<Point>                      // in Point's defining module
```

Coherence: at most one instance per (trait, head type) program-wide, no orphans
(impl lives in the trait's or head type's module), O(1) lookup. Impl heads are
**nominal** (tuple/record/function-type targets fail at parse —
`E-COHERENCE-HEAD`). Default methods allowed. The derivable set is `Eq`, `Ord`,
`Show`, `Hash`, `Encode`, `Decode`. See
[traits & impls](../guide/05-traits-and-impls.md).

## Expressions

`Expr = OrExpr`; the precedence nesting is `OrExpr > AndExpr > OpExpr > AddExpr >
MulExpr > UnaryExpr > PostfixExpr > PrimaryExpr` (see
[Precedence](#precedence)). Primary expression forms:

| Form | Example |
| --- | --- |
| Literal / Ident | `42`, `name` |
| Constructor / record construction | `Some(x)`, `User { id: 1 }`, `Editor.Doc { id }` |
| Parenthesized / tuple / unit | `(e)`, `(a, b)`, `()` |
| Record / array | `{ x: 1 }`, `[1, 2]` |
| `if` | `if c { a } else { b }` |
| `match` | `match e { … }` |
| `for` comprehension | `for x in xs { body }` (compiler support landing — currently `E-PARSE` as an expression) |
| `do` | `do { … }` |
| `pure(e)` | `pure(a + b)` |
| `try`/`catch` | `try { … } catch (e: E) { … }` |
| `await` | `await e` |
| lambda | `(a, b) => a + b` |
| dynamic import | `import(App.Editor)` |

There is **no** bare block expression: `{` in expression position always opens a
`RecordExpr` (so `{ x }` is record shorthand). Blocks exist only as
fn/lambda/if/match arm/do bodies; `do { }` sequences.

### if / match

```flint
let label = if score >= 60 { "pass" } else { "fail" }   // expression → needs else
match s {
  Circle(r)             => 3.14159 * r * r,
  Rect(w, h)            => w * h,
  Named({ label, .. })  => 0.0,   // record-payload patterns are parenthesized
}
```

`if` is an expression; the condition **must** be `Bool` (no truthiness). An `if`
used for a value requires `else`. `match` is an exhaustiveness-checked
expression. Pattern forms: `_`, literals, bindings, variants `Some(x)`, records
`{ name, age: a, .. }`, arrays `[x, ..]`, tuples `(a, b)`. Guards: `[x] if x > 0
=> …`. See [enums & matching](../guide/04-enums-and-matching.md).

### Lambdas

```flint
let inc = (x: Int) => x + 1
let add = (a, b) => a + b        // param types inferred from expected type
map(xs, (_) => 0)                // _ discards a param
(x: Int) => { let y = x + 1  y * 2 }   // block body
```

JS arrow syntax; **parens are required** (`x => e` is not legal). Param types are
inferred bidirectionally from the expected function type. Body is an expression
or a `{ … }` block.

### for comprehension

`for x in xs { body } : Array<B>` is pure sugar for `map` — it executes nothing.
Iterating over effects **collects** them (`Array<Effect<Unit>>`); sequencing is
explicit library code. Emitted JS mirrors the source (`xs.map((x) => …)`). The
header follows the same no-record-construction rule as `if`/`match`. See
[for comprehensions](../guide/14-for-comprehensions.md).

> **Status:** compiler support for the comprehension form is landing separately;
> the current compiler rejects `for` in expression position (`E-PARSE`).

### do / pure

```flint
do {
  let x <- m        // monadic bind
  let y = e         // pure binding
  pure(x + y)       // trailing expr = result
}
```

`<-` binds, `let … =` is a pure binding, the trailing expression is the result.
`pure(e)` targets the block's monad (or the expected type outside a do block;
else `E-PURE-AMBIG`). See [do-notation](../guide/13-do-notation.md),
[effects](../guide/11-effects.md).

### try / catch

```flint
let r = try { Ok(decode(u)) } catch (e: DecodeError) { Err(e) }
```

Block-expression shaped like `if`/`else`: both blocks produce the same type, and
the catch type equals the thrown type exactly (alias expansion, no widening). The
try block is the only place a non-throwing function may call throwable code. The
fence catches **only** the typed channel — panics (`!`) and foreign junk
re-propagate. A try block with no throwable call is `E-TRY-PURE`. See
[typed exceptions](../guide/10-typed-exceptions.md).

### await

`await` binds **tighter** than postfix `?`/`!`, so `await e?` parses as `(await
e)?` — await first, then propagate. See [async](../guide/12-async.md).

### Postfix `?` and `!`

`e?` propagates `Err`/`None` (short-circuits the enclosing fn/do/lambda; inside a
`throws E` function, `e?` on a `Result<T, E>` throws — rule C9). `e!` unwraps or
panics — the **only** crash channel, one greppable character. See
[errors as values](../guide/09-errors-as-values.md).

### Dynamic import

`import(P)` (expression) : `Promise<Result<Module<P>, ImportError>>`. `P` must be
a static `ModulePath` literal. See [code splitting](../guide/17-code-splitting.md)
and [bundling](./bundling.md).

## Modules, imports, exports

```flint
module Auth.Session
import Std.Array (first, fold)          // selective
import Std.Array as A                    // namespace qualifier (compile-time)
import Std.Array (first as head)         // rename
import Assets.Config (config) with { type: "json" }   // typed asset

export function login(u: String) -> Option<Session> { ... }
export { User as Account } from Auth.Store            // re-export
export * from Auth.Store                              // barrel
export { type Doc } from Auth.Api                     // opaque re-export
```

One `module X.Y` per file (path ↔ location). Imports sit right after the header.
Type-only erasure is automatic (no `import type`). Namespace import binds a
compile-time qualifier, not a runtime object. Asset kinds: `json` | `text` |
`url` | `bytes`. Module blocks (`module Types { … }`) are real child modules;
abstract types come from per-field / per-variant `export`. Sealed subtrees are a
`flint.json "sealed"` list, not syntax. See [modules](../guide/15-modules.md),
[interfaces](./interfaces.md), [bundling](./bundling.md).

## Foreign (FFI)

```flint
export foreign type GeoWatch                          // opaque, erased
export foreign async function currentPosition(ms: Int) -> Coords throws JsError
export foreign let lastKnown: Effect<Option<Coords>>
foreign function jsonParse(s: String) -> Json throws JsError
```

`foreign` is the only interop; a module `M.flint` may have a sibling `M.ffi.js`
companion whose same-named exports back the `foreign` members (no body).
`foreign type` is opaque. Fallibility is the `throws JsError` coloring (or
`Effect<Except<T>>`). Foreign generics must be unbounded (`E-FFI-BOUND`). See
[FFI](../guide/16-ffi.md) and [interfaces](./interfaces.md).
