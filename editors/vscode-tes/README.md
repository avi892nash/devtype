# tes — VS Code syntax highlighting

TextMate-based syntax highlighting for the **tes** language (a sound, statically-typed
language that compiles to JavaScript). Highlights both source files (`.tes`) and
auto-derived interface files (`.tei`).

The grammar is authored against the normative spec in `grammar/tes.ebnf` and
cross-checked against the standard library (`compiler/std/*.tes`) and the examples
(`examples/**/*.tes`, `examples/app/Editor/Mount.tei`).

## Features

- All 33 reserved keywords plus the contextual `from` / `with` and the `.tei`-only `interface`.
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
ln -s "$(pwd)/editors/vscode-tes" ~/.vscode/extensions/tes-lang-0.1.0
```

Then reload VS Code (Developer: Reload Window). Open any `.tes` / `.tei` file, or the samples
in `sample/`.

### Package + install (vsce)

```sh
cd editors/vscode-tes
npx --yes @vscode/vsce package          # produces tes-lang-0.1.0.vsix
code --install-extension tes-lang-0.1.0.vsix
```

## Screenshot

<!-- TODO: add a screenshot of sample/showcase.tes with highlighting -->
_Open `sample/showcase.tes` or `sample/kitchen-sink.tes` to eyeball the highlighting._

## Scope → token reference

| Language element | TextMate scope |
| --- | --- |
| `//` line comment | `comment.line.double-slash.tes` |
| `/* … */` (nestable) block comment | `comment.block.tes` |
| Control keywords (`if else match do for in try catch return await`) | `keyword.control.tes` |
| Import/export words (`import export from with as`) | `keyword.control.import.tes` |
| Declaration keywords (`function type enum trait impl module interface foreign`) | `storage.type.tes` (`.function` for `function`) |
| Modifiers (`async throws derive`) | `storage.modifier.tes` |
| `infixl infixr infix` | `keyword.other.fixity.tes` |
| `let pure` | `keyword.other.tes` |
| `and or not` | `keyword.operator.word.tes` |
| `true false` | `constant.language.boolean.tes` |
| Function name (declaration) | `entity.name.function.tes` |
| Function name (call site) | `entity.name.function.call.tes` |
| Type / constructor names (Upper) | `entity.name.type.tes` |
| Module / import path | `entity.name.namespace.tes` |
| `Int` literal | `constant.numeric.integer.tes` |
| `Number` (float) literal | `constant.numeric.float.tes` |
| Plain string | `string.quoted.double.tes` |
| Char literal | `string.quoted.single.tes` |
| Backtick template | `string.template.tes` |
| `${ … }` interpolation region | `meta.template.expression.tes` |
| Escape sequences | `constant.character.escape.tes` |
| Record field / label (`field:`) | `variable.other.member.tes` |
| Field access (`.field`) | `variable.other.member.tes` (dot: `punctuation.accessor.tes`) |
| Arrows `-> => <-` | `keyword.operator.arrow.tes` |
| Pipe `\|>` | `keyword.operator.pipe.tes` |
| Spread / range `.. ...` | `keyword.operator.spread.tes` |
| Comparisons `== != <= >=` | `keyword.operator.comparison.tes` |
| Append `++` | `keyword.operator.append.tes` |
| Propagate `?` | `keyword.operator.propagate.tes` |
| Unwrap `!` | `keyword.operator.unwrap.tes` |
| Arithmetic / user operators | `keyword.operator.arithmetic.tes` |
| Fixity operator glyph | `keyword.operator.symbol.tes` |
| `< >` (generics / comparison) | `punctuation.definition.typeparameters.tes` |
| Braces / brackets / parens | `punctuation.section.*.tes` |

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
