# DevType — VS Code syntax highlighting

TextMate-based syntax highlighting for the **DevType** language (a sound, statically-typed
language that compiles to JavaScript). Highlights both source files (`.dt`) and
auto-derived interface files (`.dti`).

The grammar is authored against the normative spec in `grammar/devtype.ebnf` and
cross-checked against the standard library (`compiler/std/*.dt`) and the examples
(`examples/**/*.dt`, `examples/app/Editor/Mount.dti`).

## Features

- All 33 reserved keywords plus the contextual `from` / `with` and the `.dti`-only `interface`.
- Nestable `/* … */` block comments and `//` line comments (comments win mid-operator: `a+//x`).
- Plain `"…"` strings (no interpolation), `'…'` char literals, and backtick templates with
  `${expr}` interpolation that recursively re-enters the full expression grammar (including
  nested templates).
- Escapes `\n \r \t \0 \\ \" \' \` \$ \u{H…}`.
- `Int` and `Number` (float, with exponent) literals.
- Type names, module/namespace paths, function/type/enum/trait declarations, `impl` /
  `derive impl` heads, `foreign` signatures, and fixity declarations (the operator glyph is
  highlighted as an operator).
- Arrow lambdas, `|>` pipelines, postfix `?` (propagate) and `!` (unwrap), record update
  spread `{ ..u, x: 1 }`, `for … in` comprehensions, `try`/`catch`, and `do` blocks.
- Punctuation scopes for `{} [] ()` so bracket-pair colorization works.

## Install locally

### Quick dev flow (symlink into your extensions folder)

```sh
ln -s "$(pwd)/editors/vscode-devtype" ~/.vscode/extensions/devtype-lang-0.1.0
```

Then reload VS Code (Developer: Reload Window). Open any `.dt` / `.dti` file, or the samples
in `sample/`.

### Package + install (vsce)

```sh
cd editors/vscode-devtype
npx --yes @vscode/vsce package          # produces devtype-lang-0.1.0.vsix
code --install-extension devtype-lang-0.1.0.vsix
```

## Screenshot

<!-- TODO: add a screenshot of sample/showcase.dt with highlighting -->
_Open `sample/showcase.dt` or `sample/kitchen-sink.dt` to eyeball the highlighting._

## Scope → token reference

| Language element | TextMate scope |
| --- | --- |
| `//` line comment | `comment.line.double-slash.devtype` |
| `/* … */` (nestable) block comment | `comment.block.devtype` |
| Control keywords (`if else match do for in try catch return await`) | `keyword.control.devtype` |
| Import/export words (`import export from with as`) | `keyword.control.import.devtype` |
| Declaration keywords (`function type enum trait impl module interface foreign`) | `storage.type.devtype` (`.function` for `function`) |
| Modifiers (`async throws derive`) | `storage.modifier.devtype` |
| `infixl infixr infix` | `keyword.other.fixity.devtype` |
| `let pure` | `keyword.other.devtype` |
| `and or not` | `keyword.operator.word.devtype` |
| `true false` | `constant.language.boolean.devtype` |
| Function name (declaration) | `entity.name.function.devtype` |
| Function name (call site) | `entity.name.function.call.devtype` |
| Type / constructor names (Upper) | `entity.name.type.devtype` |
| Module / import path | `entity.name.namespace.devtype` |
| `Int` literal | `constant.numeric.integer.devtype` |
| `Number` (float) literal | `constant.numeric.float.devtype` |
| Plain string | `string.quoted.double.devtype` |
| Char literal | `string.quoted.single.devtype` |
| Backtick template | `string.template.devtype` |
| `${ … }` interpolation region | `meta.template.expression.devtype` |
| Escape sequences | `constant.character.escape.devtype` |
| Record field / label (`field:`) | `variable.other.member.devtype` |
| Field access (`.field`) | `variable.other.member.devtype` (dot: `punctuation.accessor.devtype`) |
| Arrows `-> => <-` | `keyword.operator.arrow.devtype` |
| Pipe `\|>` | `keyword.operator.pipe.devtype` |
| Spread / range `.. ...` | `keyword.operator.spread.devtype` |
| Comparisons `== != <= >=` | `keyword.operator.comparison.devtype` |
| Append `++` | `keyword.operator.append.devtype` |
| Propagate `?` | `keyword.operator.propagate.devtype` |
| Unwrap `!` | `keyword.operator.unwrap.devtype` |
| Arithmetic / user operators | `keyword.operator.arithmetic.devtype` |
| Fixity operator glyph | `keyword.operator.symbol.devtype` |
| `< >` (generics / comparison) | `punctuation.definition.typeparameters.devtype` |
| Braces / brackets / parens | `punctuation.section.*.devtype` |

## Known approximations

TextMate grammars are regular-expression based and cannot parse the language exactly. The
deliberate approximations:

- **Bare `<` / `>`** are always scoped as angle-bracket punctuation, never as comparison
  operators, so generic type arguments (`Array<T>`, `Effect<Option<Coords>>`) stay clean.
  `<=` / `>=` are still highlighted as comparison operators. A nested `>>` is therefore
  split into two angle brackets rather than munched into one operator token — which happens
  to match the spec's Gt-splitting behavior in type position.
- **Upper-initial constructors** (`Some`, `Ok`, `Circle`) are scoped `entity.name.type` just
  like real types — the grammar cannot tell a value constructor from a type name.
- **Lowercase type variables** in type position are not distinguished from ordinary
  identifiers.
- **Record labels vs. parameter names vs. let-annotations**: any `ident :` is scoped
  `variable.other.member`; TextMate cannot reliably tell which brace context it is in.
- The **line-continuation rule** (an expression continues to the next line only when the new
  line begins with a user operator) is a parser concern with no bearing on token colors, so
  it is not modeled.
