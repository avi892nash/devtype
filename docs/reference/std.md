# Standard library reference

Every standard-library module and its public surface. Signatures are given in
DevType. Types written `type X<…>` marked *(foreign)* are opaque — backed by a
companion, with no constructors or field access in DevType.

[← back to the docs index](../index.md)

## The prelude

A curated set of names is **auto-imported** into every module — you use them
with no `import` line:

- the operators `==` `!=` `<` `<=` `>` `>=` `++` `|>` and the boolean words
  `and` `or` `not`;
- the constructors `Some` `None` `Ok` `Err`;
- `println` (`Std.Console`);
- `parseInt`, `intToString`, `numberToString` (`Std.Number`);
- `applyTo`/`|>` (`Std.Function`).

`okOr` is **not** in the prelude — bring it in with `import Std.Option (okOr)`.

Everything else is imported explicitly, e.g. `import Std.Array (first, fold)`.

## `Std.Array`

The immutable, homogeneous sequence. Backed by JS arrays; every operation
returns a fresh value.

```devtype
type Array<T>                                                 // (foreign)

function first<T>(xs: Array<T>) -> Option<T>
function fold<A, B>(xs: Array<A>, init: B, f: (B, A) -> B) -> B
function map<A, B>(xs: Array<A>, f: (A) -> B) -> Array<B>
function filter<T>(xs: Array<T>, pred: (T) -> Bool) -> Array<T>
function push<T>(xs: Array<T>, value: T) -> Array<T>
function length<T>(xs: Array<T>) -> Int

impl<A: Eq> Eq<Array<A>>                 // backs `==` on arrays (needs A: Eq)
impl<A> Semigroup<Array<A>>              // backs `++` on arrays (unconditional)
```

## `Std.Console`

```devtype
function println(s: String) -> Effect<Unit>
```

## `Std.Control`

The core traits, the operator fixities, and the four compiler-known `Monad`
instances.

```devtype
enum Ordering { Less, Equal, Greater }

trait Eq<T>        { function eq(self: T, other: T) -> Bool }
trait Ord<T>       { function cmp(self: T, other: T) -> Ordering }
trait Show<T>      { function show(self: T) -> String }
trait Hash<T>      { function hash(self: T) -> Int }
trait Semigroup<T> { function append(self: T, other: T) -> T }

// operator fixities (backed by the traits above)
infix  4 eq     as ==
infix  4 notEq  as !=
infix  5 lt     as <
infix  5 le     as <=
infix  5 gt     as >
infix  5 ge     as >=
infixr 6 append as ++

// combinators used by generated derive code
function thenCmp(a: Ordering, b: Ordering) -> Ordering
function cmpEqual() -> Ordering
function hashCombine(acc: Int, h: Int) -> Int

// HKT-lite
trait Functor<F<_>> { function map<A, B>(self: F<A>, f: (A) -> B) -> F<B> }
trait Monad<M<_>> {
  function pure<A>(x: A) -> M<A>
  function bind<A, B>(self: M<A>, f: (A) -> M<B>) -> M<B>
  function then<A, B>(self: M<A>, next: M<B>) -> M<B>       // default
}

impl Monad<Option<_>>
impl<E> Monad<Result<_, E>>
impl Monad<Effect<_>>
impl Monad<Promise<_>>
```

The `Monad` instances for `Option`, `Result`, `Effect`, and `Promise` live here,
so no user module can re-implement them (coherence + the orphan rule seal them).

## `Std.Effect`

```devtype
type Effect<T>                                                // (foreign)

function run<T>(e: Effect<T>) -> T
function effectPure<A>(x: A) -> Effect<A>                     // Monad hook
function effectBind<A, B>(self: Effect<A>, f: (A) -> Effect<B>) -> Effect<B>

// Sequencing an Array<Effect<Unit>> (what a `for` comprehension over effects
// collects): one effect that runs each in order.
function sequenceAll(effects: Array<Effect<Unit>>) -> Effect<Unit>
// The fused map-and-sequence form (no intermediate array).
function traverseAll_<A>(xs: Array<A>, f: (A) -> Effect<Unit>) -> Effect<Unit>
```

## `Std.Except`

```devtype
type Except<T> = Result<T, JsError>
```

## `Std.Exception`

```devtype
function throw<E, A>(e: E) -> A throws E
```

Legal only inside a matching `throws E` colored context. See
[typed exceptions](../guide/10-typed-exceptions.md).

## `Std.Function`

```devtype
function applyTo<A, B>(x: A, f: (A) -> B) -> B
infixl 1 applyTo(_, ...) as |>
```

`|>` is a hole-marker fixity: `x |> f(a)` is `f(x, a)`, and `x |> f` is `f(x)`.

## `Std.Import`

```devtype
enum ImportError { Fetch(JsError), Timeout }
```

The failure type of `import(P)`. `Module<P>` is compiler-synthesized, not
declared here. See [code splitting](../guide/17-code-splitting.md).

## `Std.Json`

```devtype
type Json                                                     // (foreign)

function stringify(j: Json) -> String
function parse(s: String) -> Json throws JsError

trait Encode<T> { function encode(self: T) -> Json }
trait Decode<T> { function decode(u: Unknown) -> T throws DecodeError }
```

`Encode`/`Decode` are derivable — `derive impl Encode<T>` / `Decode<T>` generate
straight-line codecs.

## `Std.Meta`

The typed `import.meta` analog (no ambient global).

```devtype
enum ModuleEnv { Browser, Node }
type ModuleMeta = { url: String, env: ModuleEnv }
let meta: ModuleMeta                                          // (foreign)
```

## `Std.Number`

```devtype
function parseInt(s: String) -> Option<Int>      // absence is typed, never NaN
function intToString(n: Int) -> String
function numberToString(n: Number) -> String
```

## `Std.Option`

```devtype
enum Option<T> { Some(T), None }

function map<A, B>(self: Option<A>, f: (A) -> B) -> Option<B>
function andThen<A, B>(self: Option<A>, f: (A) -> Option<B>) -> Option<B>
function unwrapOr<A>(self: Option<A>, fallback: A) -> A
function isSome<A>(self: Option<A>) -> Bool
function okOr<A, E>(self: Option<A>, err: E) -> Result<A, E>

impl<A: Eq> Eq<Option<A>>
impl<A: Ord> Ord<Option<A>>       // None < Some(_); Some compares by payload
```

## `Std.Prim`

The irreducible runtime kernel. You almost never touch it directly; it exists
for its companion (the panic/raise channels used by generated `try`/`catch`
fences and the FFI firewall).

```devtype
type DevTypeRaise                                               // (foreign)
type DevTypePanic                                               // (foreign)
function normalizeRaise<A>(e: A) -> A
```

## `Std.Promise`

Cold, native Promises.

```devtype
type Promise<T>                                               // (foreign)

function run(m: Promise<Unit>) -> Effect<Unit>       // fire from an Effect context
function all<T>(xs: Array<Promise<T>>) -> Promise<Array<T>>
function both<A, B>(a: Promise<A>, b: Promise<B>) -> Promise<(A, B)>
function promisePure<A>(x: A) -> Promise<A>                   // Monad hook
function promiseBind<A, B>(self: Promise<A>, f: (A) -> Promise<B>) -> Promise<B>
```

## `Std.Ref`

The only source of mutation. Every operation returns an `Effect`, so a `Ref`
cannot be used from a pure function.

```devtype
type Ref<T>                                                   // (foreign)

function new<T>(value: T) -> Effect<Ref<T>>
function read<T>(r: Ref<T>) -> Effect<T>
function write<T>(r: Ref<T>, value: T) -> Effect<Unit>
function modify<T>(r: Ref<T>, f: (T) -> T) -> Effect<Unit>
```

## `Std.Result`

```devtype
enum Result<T, E> { Ok(T), Err(E) }

function map<A, B, E>(self: Result<A, E>, f: (A) -> B) -> Result<B, E>
function mapErr<A, E, F>(self: Result<A, E>, f: (E) -> F) -> Result<A, F>
function andThen<A, B, E>(self: Result<A, E>, f: (A) -> Result<B, E>) -> Result<B, E>
function unwrapOr<A, E>(self: Result<A, E>, fallback: A) -> A
function isOk<A, E>(self: Result<A, E>) -> Bool
function ok<A, E>(self: Result<A, E>) -> Option<A>

impl<A: Eq, E: Eq> Eq<Result<A, E>>
```

## `Std.String`

```devtype
function isEmpty(s: String) -> Bool
function length(s: String) -> Int
function concat(a: String, b: String) -> String
function split(s: String, sep: String) -> Array<String>
function trim(s: String) -> String
```

`String` satisfies `Semigroup`, `Eq`, and `Ord` structurally (no explicit
`impl`), so `++`, `==`, and the comparisons work on strings directly; `++`
lowers to native `+`.

## `Std.Unknown`

The sanctioned crossing for data of unknown shape (parsed JSON, foreign
payloads): values arrive opaque and are narrowed by decoders.

```devtype
type Unknown                                                  // (foreign)
type DecodeError = { message: String }

function asInt(u: Unknown) -> Option<Int>
function asString(u: Unknown) -> Option<String>
function asNumber(u: Unknown) -> Option<Number>
function field(u: Unknown, name: String) -> Unknown
```

## `JsError`

`JsError` is the built-in error carrier used by the `throws JsError` coloring
and the FFI firewall. Construct one with `JsError("message")`; it is what a JS
exception becomes when it crosses into DevType. See [FFI](../guide/16-ffi.md).
