# Records and tuples

[← Back to the guide](../index.md)

Records and tuples are how you group values. A record labels its fields; a tuple
positions them. Both compile to the JavaScript you would have written by hand —
a record is a plain object, a tuple is a small array — and both are immutable,
like everything else in Flint.

## Record types

A record type lists its fields and their types:

```flint
type User = {
  id: Int,
  name: String,
  active: Bool,
}
```

Naming a record type makes it **nominal**: `User` is its own type, distinct from
any other record that happens to have the same fields. Two nominal types with
identical fields are not interchangeable. (An unnamed record written inline is
structural — more on that below.)

## Constructing a record

For a named type, construction uses the type name followed by the fields, with
the brace opening on the **same line** as the name:

```flint
let u = User { id: 1, name: "Ada", active: true }
```

```js
const u = { id: 1, name: "Ada", active: true };
```

The record *type* erases; the record *value* is an ordinary object literal.

There is one placement rule worth knowing early. The `Name { … }` form is not
allowed directly in the header of an `if`, `match`, or `for`, because the brace
there is ambiguous with the block that follows. Parenthesize if you ever need it
in that position:

```flint
match (Point { x: 1, y: 2 }) { /* … */ }
```

### Field shorthand

When a field's value comes from a binding of the same name, write the name once.
`{ name }` means `{ name: name }`:

```flint
export function register(name: String) -> User {
  let id = nextId()
  User { id, name, active: true }        // id and name are shorthand
}
```

### Anonymous records

An inline record with no type name is **structural** — its type is exactly its
shape:

```flint
export function midpoint() -> Int {
  let p = { x: 2, y: 8 }        // type: { x: Int, y: Int }
  (p.x + p.y) / 2
}
```

```js
const p = { x: 2, y: 8 };
```

Anonymous records are handy for a quick local grouping. When a shape crosses a
function boundary or you want to attach behavior to it, give it a name.

## Field access

You read a field with a dot:

```flint
export function greeting(u: User) -> String = `Hi, ${u.name}`
```

```js
function greeting(u) { return `Hi, ${u.name}`; }
```

The dot is field access and *only* field access. There is no method-call syntax
hiding behind it — `u.name` reads a field; a function that operates on a `User`
is called as `f(u)` or piped in with `|>` (see
[chapter 7](./07-operators-and-pipe.md)). If a field happens to *hold* a
function, you call it with ordinary parentheses: `u.handler(arg)`.

## Functional update

You never mutate a record; you build a new one from an old one. The functional
update spread copies a base record and overrides some fields. For a named type,
lead with the type name and put the spread first:

```flint
export function deactivate(u: User) -> User = User { ..u, active: false }
```

```js
function deactivate(u) { return { ...u, active: false }; }
```

`User { ..u, active: false }` reads "a `User` just like `u`, but with `active`
set to `false`." The original `u` is untouched.

Two rules keep the form unambiguous:

- **At most one spread**, and it must come **first**. `{ ..a, ..b }` and
  `{ x: 1, ..a }` are both errors.
- Because the result must be a `User`, carry the type name (`User { ..u, … }`).
  The name is what tells the checker the full shape being produced, so every
  field of `User` is accounted for.

## Records are closed

A record type lists *exactly* its fields — there is no row tail, no
`{ name: String, .. }` "any record that also has these" type, and no open
records. `User` is `id`, `name`, and `active`; nothing more, nothing less.

This is a deliberate choice in service of speed. Assignability between records
is **unification** — do these two shapes match? — not a subtype walk asking "is
this record at least as wide as that one?" Unification is linear and local;
subtyping is neither. Closed records are what let checking stay per-declaration
and fast (the same bargain as [mandatory signatures](./02-functions.md)).

So how do you write a function that works over "any record with an `x`"? You
name the nominal type and program against it, or you pass the field (or a small
projection function) as an explicit parameter:

```flint
function getX(p: Point) -> Int = p.x
```

That is the whole pattern: be concrete about the type, or take exactly the
capability you need as an argument.

### Abstracting a record — per-field `export`

You can hide a record's internals while still exposing the type. Inside an
exported record, a field is public only if it is individually marked `export`:

```flint
export type Account = {
  export id: AccountId,
  balance: Int,          // hidden outside this module
}
```

Consumers can hold and pass an `Account`, and read `id`, but cannot see or
construct `balance` — the smart-constructor pattern. A record with *no* exported
fields is fully opaque. This is part of the module system; see
[chapter 15](./15-modules.md).

## Tuples

A tuple groups a fixed number of values of possibly different types, positioned
rather than named. Tuples have arity **two or more** and take **no trailing
comma**:

```flint
export function coords() -> (Int, String) = (1, "one")
```

```js
function coords() { return [1, "one"]; }
```

A tuple is compiled to a fixed-length array. You take one apart by destructuring
it in a `let` (or a pattern — see
[chapter 4](./04-enums-and-matching.md)):

```flint
export function tag(pair: (Int, String)) -> String {
  let (n, label) = pair
  label ++ intToString(n)
}
```

```js
function tag(pair) {
  const n = pair[0], label = pair[1];
  return label + intToString(n);
}
```

Use `_` for a position you don't need: `let (a, _) = pair`.

Reach for a tuple when a grouping is small, local, and positional — returning a
pair from a helper, say. When the positions start to need names, or the shape
outlives the expression that made it, use a record instead.

## In JavaScript terms

- **A record is a plain object; a tuple is a plain array.** No classes, no
  wrapper types, no runtime tags. `User { id: 1, name: "Ada" }` emits
  `{ id: 1, name: "Ada" }`, and `(1, "one")` emits `[1, "one"]`.
- **Spread update is the object spread you already use.** `User { ..u, active:
  false }` compiles straight to `{ ...u, active: false }` — with the compiler
  guaranteeing the result really is a full `User`, and the original never
  mutated.
- **Field access is just `.field`.** The catch, coming *from* JavaScript, is
  that `.` never triggers a method call or a getter — it only reads a field. Free
  functions and `|>` replace `obj.method(...)`.
- **Nominal, not structural (for named types).** Unlike TypeScript's structural
  `interface`, two Flint record types with the same fields are different types.
  Anonymous records *are* structural, mirroring an inline TS object type — use
  them for throwaway local shapes and name the type once it matters.
- **Closed, always.** There is no `{ x: number } & { y: number }` widening and
  no index signature standing in for "extra fields." A record is exactly its
  fields, which is what keeps type-checking linear.

---

Next: [enums and matching](./04-enums-and-matching.md). See also
[values and types](./01-values-and-types.md),
[functions](./02-functions.md),
[operators and the pipe](./07-operators-and-pipe.md),
[modules](./15-modules.md), and the
[syntax reference](../reference/syntax.md).
