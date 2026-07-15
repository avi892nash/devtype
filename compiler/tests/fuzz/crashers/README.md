# Fuzz regression crashers

Minimized inputs that once broke (or stress a hardening invariant of) the
lexer / parser / FFI scanner. Replayed by
`compiler/crates/devtype_cli/tests/fuzz.rs::regression_crashers`, which asserts each
runs all three targets without panicking and with every diagnostic span valid.

The replay runs on a 64 MiB worker stack: the deep-nesting inputs here exceed
`MAX_PARSE_DEPTH`, so a bounded descent needs more than the default ~2 MiB test
thread stack before the depth guard trips and returns a clean `E-PARSE`. This
matches production callers, which parse on an ordinary multi-MiB stack.

These deep-nesting inputs are not defects — they document that the parser's
recursion-depth guard fuses to `E-PARSE` instead of overflowing. Genuine
crashers found in future should be minimized and dropped here as `*.dt`.
