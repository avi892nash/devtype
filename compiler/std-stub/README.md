# Minimal `Std.*` stub (M3)

Signature-only stand-ins for the standard-library modules the example programs
import (`Std.Array`, `Std.Ref`, `Std.Except`, `Std.Import`, `Std.Meta`,
`Std.String`, `Std.Unknown`). They exist so M3's name resolver can resolve
`import Std.*` references against a real module graph *before the type checker
and the real standard library exist*.

These files declare only the names the examples reference, at plausible
signatures. They are **not** the real standard library and are **replaced in
M4** when the checker and the bundled stdlib land. Nothing here is normative.

The `Std` alias in tests points at this directory (mirroring `flint.json`'s
`"Std": "./std"`). File names need not match module headers — the resolver
discovers modules by scanning for `.flint` files and reading their `module`
headers.
