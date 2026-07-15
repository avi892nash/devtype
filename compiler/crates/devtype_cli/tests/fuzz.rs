//! Deterministic in-repo pseudo-fuzzer for the lexer, parser, and FFI scanner
//! (M11). libFuzzer / cargo-fuzz needs a nightly toolchain that is not available
//! on this machine, so this is the sanctioned fallback: seeded, structured
//! generators run a fixed iteration budget against
//!
//!   (a) [`devtype_syntax::lex`],
//!   (b) [`devtype_syntax::parse_file`],
//!   (c) [`devtype_ffi::scan`],
//!
//! asserting the hardening invariants:
//!
//!   * **never panic** — each target call runs inside `catch_unwind`; a panic
//!     saves the offending input and fails the test.
//!   * **never infinite-loop** — a watchdog thread aborts (printing the current
//!     input) if any single input takes longer than [`HANG_SECS`]; the loop
//!     itself is bounded by an iteration budget.
//!   * **parser depth limit respected** — inputs nested past
//!     [`devtype_syntax::parser::MAX_PARSE_DEPTH`] must still return (an
//!     `E-PARSE`), not overflow the stack. Deep-nesting generators exercise this.
//!   * **valid spans** — every emitted diagnostic's primary span and label
//!     spans index the source in-bounds, `start <= end`, on UTF-8 char
//!     boundaries.
//!   * **print → reparse round-trip** — for an input the parser accepts with
//!     zero diagnostics, the pretty-printer's output reparses cleanly and is a
//!     print fixed point (`print(parse(print(ast))) == print(ast)`).
//!
//! The default budget is CI-friendly and fully deterministic (fixed base seed).
//! Set `FUZZ_ITERS` to run more locally (the M11 hardening run used ~100k across
//! the generators). Any crasher found is minimized and checked in under
//! `tests/fuzz/crashers/`, replayed by [`regression_crashers`].

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use devtype_base::{Diagnostic, FileId, Interner};
use devtype_syntax::parser::MAX_PARSE_DEPTH;
use devtype_syntax::{lex, parser::parse_file, printer::print_file};

const FILE: FileId = FileId(0);
/// Abort if a single input takes longer than this — a hang signal.
const HANG_SECS: u64 = 20;
/// Default per-generator iteration budget (CI-friendly). Override with
/// `FUZZ_ITERS`.
const DEFAULT_ITERS: u64 = 2500;

// ---------------------------------------------------------------------------
// Deterministic PRNG — SplitMix64. No external crates.
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % (n as u64)) as usize
    }
    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len())]
    }
    fn chance(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

// ---------------------------------------------------------------------------
// Generators.
// ---------------------------------------------------------------------------

/// A vocabulary of DevType lexemes: keywords, punctuation, operators, literals,
/// and the tricky bits (interpolation, comments, unicode, escapes).
const TOKENS: &[&str] = &[
    "module",
    "import",
    "export",
    "function",
    "async",
    "await",
    "throws",
    "try",
    "catch",
    "do",
    "pure",
    "let",
    "match",
    "if",
    "else",
    "for",
    "in",
    "type",
    "enum",
    "trait",
    "impl",
    "derive",
    "foreign",
    "return",
    "true",
    "false",
    "M",
    "Foo",
    "Bar",
    "x",
    "y",
    "_",
    "Int",
    "String",
    "Bool",
    "Option",
    "Result",
    "Some",
    "None",
    "Ok",
    "Err",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    "<",
    ">",
    ",",
    ".",
    ":",
    ";",
    "->",
    "=>",
    "|",
    "||",
    "&&",
    "?",
    "!",
    "=",
    "==",
    "!=",
    "<=",
    ">=",
    "+",
    "-",
    "*",
    "/",
    "++",
    "<-",
    "@",
    "0",
    "42",
    "3.14",
    "0xff",
    "1e9",
    "\"str\"",
    "\"a${x}b\"",
    "'c'",
    "`tpl`",
    "// line\n",
    "/* block */",
    "\n",
    "\r\n",
    "\r",
    " ",
    "\t",
    "λ",
    "café",
    "🦀",
    "\u{200b}",
    "\u{0301}",
    "\\n",
    "\"unterminated",
    "'",
    "`${",
    "/* unterminated",
    "...",
    "..",
];

/// Small, valid DevType programs used as mutation seeds.
const SEEDS: &[&str] = &[
    "module M\nexport function f(x: Int) -> Int = x\n",
    "module M\nexport function g(a: Int, b: Int) -> Int {\n  let s = a + b\n  s\n}\n",
    "module M\nexport enum Color { Red, Green, Blue }\n",
    "module M\ntype Pair = { a: Int, b: Int }\n",
    "module M\nexport function h(o: Option<Int>) -> Option<Int> {\n  let x = o?\n  Some(x)\n}\n",
    "module M\nexport function m(c: Color) -> Int {\n  match c {\n    Red => 0\n    Green => 1\n    Blue => 2\n  }\n}\n",
    "module M\nexport function p(xs: Array<Int>) -> Array<Int> = for x in xs { x + 1 }\n",
    "module M\nexport function t(r: Result<Int, String>) -> Result<Int, String> {\n  try { Ok(r?) } catch (e: String) { Err(e) }\n}\n",
    "module M\nexport function s(n: Int) -> String = \"n=${n}\"\n",
    "module M\nexport function pipe(x: Int) -> Int = x |> inc |> inc\n",
];

/// A random soup of vocabulary tokens joined with random separators.
fn gen_token_soup(rng: &mut Rng) -> String {
    let n = 1 + rng.below(60);
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(rng.pick(TOKENS));
        if rng.chance(3) {
            s.push(rng.pick(&[' ', '\n', '\t']));
        }
    }
    s
}

/// A real seed with random byte-level mutations applied.
fn gen_mutated_seed(rng: &mut Rng) -> String {
    let mut bytes: Vec<u8> = rng.pick(SEEDS).as_bytes().to_vec();
    let muts = 1 + rng.below(6);
    for _ in 0..muts {
        if bytes.is_empty() {
            break;
        }
        match rng.below(5) {
            0 => {
                // delete a byte
                let i = rng.below(bytes.len());
                bytes.remove(i);
            }
            1 => {
                // duplicate a byte
                let i = rng.below(bytes.len());
                let b = bytes[i];
                bytes.insert(i, b);
            }
            2 => {
                // overwrite with a printable ASCII byte
                let i = rng.below(bytes.len());
                bytes[i] = 0x20 + (rng.below(0x5f) as u8);
            }
            3 => {
                // truncate
                let i = rng.below(bytes.len());
                bytes.truncate(i);
            }
            _ => {
                // insert a vocabulary token
                let i = rng.below(bytes.len() + 1);
                let tok = rng.pick(TOKENS).as_bytes();
                for (k, &b) in tok.iter().enumerate() {
                    bytes.insert(i + k, b);
                }
            }
        }
    }
    // Repair to valid UTF-8 (byte surgery can split a multibyte scalar); the
    // targets require `&str`. `from_utf8_lossy` is deterministic.
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Deeply nested brackets/types/expressions — designed to blow past
/// `MAX_PARSE_DEPTH` and stress the depth guard.
fn gen_deep_nesting(rng: &mut Rng) -> String {
    let depth = MAX_PARSE_DEPTH as usize + 1 + rng.below(500);
    let (open, close): (&str, &str) = rng.pick(&[
        ("(", ")"),
        ("[", "]"),
        ("{", "}"),
        ("Option<", ">"),
        ("(", ""), // deliberately unterminated
        ("[1,", ""),
    ]);
    let mut s = String::from("module M\nexport function f() -> Int = ");
    for _ in 0..depth {
        s.push_str(open);
    }
    s.push('0');
    for _ in 0..depth {
        s.push_str(close);
    }
    s.push('\n');
    s
}

/// Unterminated constructs of every flavor.
fn gen_unterminated(rng: &mut Rng) -> String {
    let base = rng.pick(&[
        "module M\nexport function f() -> String = \"abc",
        "module M\nexport function f() -> String = \"a${x",
        "module M\nexport function f() -> String = `abc",
        "module M\nexport function f() -> String = `a${x",
        "module M\n/* block comment never closed",
        "module M\nexport function f(x: 'c",
        "module M\nexport function f(a: Int, b: Int",
        "module M\nexport enum E { A, B",
        "module M\ntype T = { a: Int",
        "module M\nexport function f() -> Int = (((",
        "module M\nexport function f() -> Option<Int",
    ]);
    let mut s = String::from(base);
    // Optionally append more soup after the unterminated opener.
    if rng.chance(2) {
        s.push_str(&gen_token_soup(rng));
    }
    s
}

/// Unicode / newline-flag edge cases.
fn gen_unicode_newlines(rng: &mut Rng) -> String {
    let pieces = &[
        "\u{feff}module M\n",                             // BOM
        "module M\r\nexport function f() -> Int = 1\r\n", // CRLF
        "module M\rexport function f() -> Int = 1\r",     // lone CR
        "module M\nlet café = 1\n",
        "module M\nlet naïve\u{0301} = 2\n", // combining mark
        "module M\nlet 🦀 = 3\n",            // emoji ident (invalid)
        "module M\nlet a\u{200b}b = 4\n",    // zero-width space
        "module M\nexport function f() -> Int =\n  1\n  + 2\n", // newline-flag continuation
        "module M\nexport function f() -> Int = 1\n  |> g\n", // leading-op continuation
        "module M\nlet s = \"\u{1f600}\u{0301}\u{202e}rtl\"\n",
    ];
    let n = 1 + rng.below(4);
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(rng.pick(pieces));
    }
    s
}

/// FFI-companion-shaped soup (for the scanner target): ESM-ish fragments.
fn gen_companion_soup(rng: &mut Rng) -> String {
    let toks = &[
        "export ",
        "function ",
        "const ",
        "async ",
        "=> ",
        "( ",
        ") ",
        "{ ",
        "} ",
        "[ ",
        "] ",
        "return ",
        "import ",
        "from ",
        "\"x\" ",
        "eval(",
        "require(",
        "module.exports",
        "export default ",
        "export * ",
        "await ",
        "import(",
        "`${",
        "class ",
        ", ",
        "\n",
        ";",
    ];
    let n = 1 + rng.below(50);
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(rng.pick(toks));
    }
    s
}

/// The full generator set, indexed by category for reproducible seeds.
fn generate(cat: usize, rng: &mut Rng) -> String {
    match cat {
        0 => gen_token_soup(rng),
        1 => gen_mutated_seed(rng),
        2 => gen_deep_nesting(rng),
        3 => gen_unterminated(rng),
        4 => gen_unicode_newlines(rng),
        _ => gen_companion_soup(rng),
    }
}

const NUM_CATS: usize = 6;

// ---------------------------------------------------------------------------
// Invariant checks.
// ---------------------------------------------------------------------------

/// Every span in `diags` indexes `src` in-bounds, `start <= end`, on UTF-8
/// boundaries. Returns an error string naming the first violation.
fn check_spans(src: &str, diags: &[Diagnostic]) -> Result<(), String> {
    let len = src.len() as u32;
    let one = |what: &str, sp: devtype_base::Span| -> Result<(), String> {
        // Cross-file labels are legal in real multi-file diagnostics, but a
        // single-file fuzz input only has FILE; anything else is a bug.
        if sp.file != FILE {
            return Err(format!("{what}: span in unexpected file {:?}", sp.file));
        }
        if sp.start > sp.end {
            return Err(format!("{what}: start {} > end {}", sp.start, sp.end));
        }
        if sp.end > len {
            return Err(format!("{what}: end {} out of bounds (len {len})", sp.end));
        }
        if !src.is_char_boundary(sp.start as usize) {
            return Err(format!("{what}: start {} not a char boundary", sp.start));
        }
        if !src.is_char_boundary(sp.end as usize) {
            return Err(format!("{what}: end {} not a char boundary", sp.end));
        }
        Ok(())
    };
    for d in diags {
        one("primary", d.primary)?;
        for (i, l) in d.labels.iter().enumerate() {
            one(&format!("label[{i}]"), l.span)?;
        }
    }
    Ok(())
}

/// Run all three targets on `src`, checking span validity and the print
/// round-trip. Returns `Err(reason)` on any invariant violation (no panic).
fn run_targets(src: &str) -> Result<(), String> {
    // (a) lexer
    let interner = Interner::new();
    let (_toks, lex_diags) = lex(FILE, src, &interner);
    check_spans(src, &lex_diags).map_err(|e| format!("lexer span: {e}"))?;

    // (b) parser
    let pr = parse_file(src, &interner, FILE);
    check_spans(src, &pr.diags).map_err(|e| format!("parser span: {e}"))?;

    // print → reparse round-trip for a clean parse.
    if pr.diags.is_empty() {
        let printed = print_file(&pr.ast, &interner, &pr.root);
        let interner2 = Interner::new();
        let pr2 = parse_file(&printed, &interner2, FILE);
        if !pr2.diags.is_empty() {
            return Err(format!(
                "printer emitted unparseable output ({} diags); printed:\n{printed}",
                pr2.diags.len()
            ));
        }
        let printed2 = print_file(&pr2.ast, &interner2, &pr2.root);
        if printed != printed2 {
            return Err(format!(
                "printer not a fixed point:\n--- first ---\n{printed}\n--- second ---\n{printed2}"
            ));
        }
    }

    // (c) FFI companion scanner
    let scan = devtype_ffi::scan(FILE, src);
    check_spans(src, &scan.lints).map_err(|e| format!("scanner span: {e}"))?;

    Ok(())
}

// ---------------------------------------------------------------------------
// The fuzz driver.
// ---------------------------------------------------------------------------

/// A watchdog that aborts the process (printing the offending input) if a single
/// input hangs. Deterministic termination is a hardening invariant.
struct Watchdog {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Watchdog {
    fn start(current: Arc<Mutex<String>>, heartbeat: Arc<AtomicU64>) -> Watchdog {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut last_beat = heartbeat.load(Ordering::Relaxed);
            let mut stalls = 0u64;
            while !stop2.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let beat = heartbeat.load(Ordering::Relaxed);
                if beat == last_beat {
                    stalls += 1;
                    if stalls >= HANG_SECS {
                        let input = current.lock().unwrap().clone();
                        eprintln!(
                            "FUZZ HANG: no progress for {HANG_SECS}s on input ({} bytes):\n{input:?}",
                            input.len()
                        );
                        std::process::abort();
                    }
                } else {
                    stalls = 0;
                    last_beat = beat;
                }
            }
        });
        Watchdog {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn iters() -> u64 {
    std::env::var("FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_ITERS)
}

/// Run `f` on a worker thread with a generous 64 MiB stack.
///
/// The parser bounds recursion at `MAX_PARSE_DEPTH` (~1000) and returns an
/// `E-PARSE` rather than recursing without limit — but a *bounded* 1000-deep
/// descent still consumes stack proportional to depth (roughly a dozen frames
/// per level for the precedence-climbing expression path), which exceeds the
/// test harness's default ~2 MiB thread stack before the guard trips. Production
/// callers parse on an ordinary multi-MiB stack; the deep-nesting generator
/// deliberately exceeds `MAX_PARSE_DEPTH`, so the fuzz driver runs on a large
/// stack to observe the guaranteed "returns cleanly, never aborts" behaviour.
/// (This mirrors `devtype_syntax/tests/parser_tests.rs::with_big_stack`.)
fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(f)
        .expect("spawn worker")
        .join()
        .expect("fuzz worker aborted (stack overflow?) — the depth guard failed")
}

/// The fuzz loop. Runs on a large-stack worker (see [`with_big_stack`]) and
/// returns `Err(detailed message)` on the first crasher/invariant violation so
/// the message survives the thread boundary.
fn run_fuzz(
    per_cat: u64,
    current: Arc<Mutex<String>>,
    heartbeat: Arc<AtomicU64>,
) -> Result<u64, String> {
    let mut count: u64 = 0;
    for cat in 0..NUM_CATS {
        for i in 0..per_cat {
            // Deterministic per-(category, iteration) seed.
            let seed = 0xF1A7_0000_0000_0000 ^ ((cat as u64) << 40) ^ i.wrapping_mul(0x1000_0193);
            let mut rng = Rng::new(seed);
            let input = generate(cat, &mut rng);

            *current.lock().unwrap() = input.clone();

            // never-panic: capture and report the crashing input.
            let res = catch_unwind(AssertUnwindSafe(|| run_targets(&input)));
            match res {
                Err(_panic) => {
                    return Err(format!(
                        "FUZZ PANIC in cat {cat} iter {i} (seed {seed:#x}) on input ({} bytes):\n{input:?}",
                        input.len()
                    ));
                }
                Ok(Err(reason)) => {
                    return Err(format!(
                        "FUZZ INVARIANT cat {cat} iter {i} (seed {seed:#x}): {reason}\n--- input ({} bytes) ---\n{input:?}",
                        input.len()
                    ));
                }
                Ok(Ok(())) => {}
            }

            count += 1;
            heartbeat.store(count, Ordering::Relaxed);
        }
    }
    Ok(count)
}

#[test]
fn fuzz_lexer_parser_scanner() {
    let per_cat = iters();
    let current = Arc::new(Mutex::new(String::new()));
    let heartbeat = Arc::new(AtomicU64::new(0));
    let _watchdog = Watchdog::start(current.clone(), heartbeat.clone());

    let (c, h) = (current.clone(), heartbeat.clone());
    let result = with_big_stack(move || run_fuzz(per_cat, c, h));
    match result {
        Ok(count) => assert_eq!(count, per_cat * NUM_CATS as u64),
        Err(msg) => panic!("{msg}"),
    }
}

/// Replay every minimized crasher checked in under `tests/fuzz/crashers/`:
/// each must run all targets without panicking and satisfy every invariant.
#[test]
fn regression_crashers() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("tests/fuzz/crashers");
    if !dir.is_dir() {
        return; // no crashers found during hardening — nothing to replay.
    }
    let mut inputs = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && path.extension().is_some_and(|e| e == "dt") {
            inputs.push((path.clone(), std::fs::read_to_string(&path).unwrap()));
        }
    }
    let n = inputs.len();
    // Replay on a large stack: some crashers are deep-nesting inputs whose
    // bounded descent needs more than the default test-thread stack.
    with_big_stack(move || {
        for (path, src) in inputs {
            let res = catch_unwind(AssertUnwindSafe(|| run_targets(&src)));
            match res {
                Err(_) => panic!("crasher {} still PANICS", path.display()),
                Ok(Err(reason)) => panic!("crasher {} still violates: {reason}", path.display()),
                Ok(Ok(())) => {}
            }
        }
    });
    eprintln!("replayed {n} regression crashers");
}
