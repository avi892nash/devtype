//! Unit/integration tests for `flint_base`: the interner (including concurrent
//! use), source-map line/column lookups, and the ErrCode inventory.

use std::collections::HashSet;
use std::sync::Arc;

use flint_base::{render, Diagnostic, ErrCode, Interner, Severity, SourceMap, Span, Style};

// ---- Interner -----------------------------------------------------------

#[test]
fn interner_dedups_and_resolves() {
    let interner = Interner::new();
    let a = interner.intern("hello");
    let b = interner.intern("world");
    let a2 = interner.intern("hello");

    assert_eq!(a, a2, "equal strings intern to the same symbol");
    assert_ne!(a, b);
    assert_eq!(&*interner.resolve(a), "hello");
    assert_eq!(&*interner.resolve(b), "world");
    assert_eq!(interner.len(), 2);
}

#[test]
fn interner_handles_empty_and_unicode() {
    let interner = Interner::new();
    let empty = interner.intern("");
    let uni = interner.intern("café→λ");
    assert_eq!(&*interner.resolve(empty), "");
    assert_eq!(&*interner.resolve(uni), "café→λ");
    assert_ne!(empty, uni);
}

#[test]
fn interner_concurrent_interning_is_consistent() {
    // Hammer the interner from many rayon threads with a small, overlapping key
    // set. Every thread must agree on the symbol for each key, and the total
    // number of distinct symbols must equal the number of distinct keys.
    let interner = Arc::new(Interner::new());
    const KEYS: usize = 64;
    const THREADS: usize = 32;

    let keys: Vec<String> = (0..KEYS).map(|i| format!("sym_{i}")).collect();

    let per_thread: Vec<Vec<(String, u32)>> = {
        use rayon::prelude::*;
        (0..THREADS)
            .into_par_iter()
            .map(|_| {
                keys.iter()
                    .map(|k| (k.clone(), interner.intern(k).0))
                    .collect::<Vec<_>>()
            })
            .collect()
    };

    // All threads must map each key to the same symbol id.
    let reference = &per_thread[0];
    for other in &per_thread[1..] {
        assert_eq!(reference, other, "threads disagree on interned symbols");
    }

    // Exactly KEYS distinct symbols were created.
    let distinct: HashSet<u32> = reference.iter().map(|(_, id)| *id).collect();
    assert_eq!(distinct.len(), KEYS);
    assert_eq!(interner.len(), KEYS);

    // And they still resolve correctly.
    for (k, id) in reference {
        assert_eq!(&*interner.resolve(flint_base::Symbol(*id)), k.as_str());
    }
}

#[test]
fn interner_resolve_does_not_deadlock_while_interning() {
    // One thread continuously interns fresh strings while another continuously
    // resolves already-interned symbols. Because resolve and intern touch only
    // the relevant shard's lock (and resolve takes a read lock), this must make
    // progress without deadlocking. Pre-seed a batch to resolve.
    use std::thread;

    let interner = Arc::new(Interner::new());
    const N: usize = 1000;

    let seeded: Vec<flint_base::Symbol> = (0..N)
        .map(|i| interner.intern(&format!("seed_{i}")))
        .collect();

    let writer = {
        let interner = Arc::clone(&interner);
        thread::spawn(move || {
            for i in 0..N {
                interner.intern(&format!("fresh_{i}"));
            }
        })
    };

    let reader = {
        let interner = Arc::clone(&interner);
        thread::spawn(move || {
            // Resolve every seeded symbol many times concurrently with the
            // writer's interning. Verify each resolves to its original string.
            for _ in 0..50 {
                for (i, &sym) in seeded.iter().enumerate() {
                    assert_eq!(&*interner.resolve(sym), format!("seed_{i}").as_str());
                }
            }
        })
    };

    writer.join().expect("writer thread panicked");
    reader.join().expect("reader thread panicked");

    // All fresh + seeded strings interned exactly once each.
    assert_eq!(interner.len(), 2 * N);
}

// ---- SourceMap ----------------------------------------------------------

#[test]
fn source_map_line_col_basic() {
    let mut sm = SourceMap::new();
    // Bytes:  a b \n c d e \n f
    //         0 1 2  3 4 5 6  7
    let f = sm.add_file("test.flint", "ab\ncde\nf");

    assert_eq!((sm.line_col(f, 0).line, sm.line_col(f, 0).column), (1, 1));
    assert_eq!((sm.line_col(f, 1).line, sm.line_col(f, 1).column), (1, 2));
    // Offset 2 is the '\n' itself — still on line 1, column 3.
    assert_eq!((sm.line_col(f, 2).line, sm.line_col(f, 2).column), (1, 3));
    // Offset 3 is 'c', start of line 2.
    assert_eq!((sm.line_col(f, 3).line, sm.line_col(f, 3).column), (2, 1));
    // Offset 7 is 'f', line 3 column 1.
    assert_eq!((sm.line_col(f, 7).line, sm.line_col(f, 7).column), (3, 1));
}

#[test]
fn source_map_edge_offsets_clamp() {
    let mut sm = SourceMap::new();
    let text = "abc"; // len 3, single line
    let f = sm.add_file("x.flint", text);

    // Offset at exactly len() is the position just past the last char.
    let end = sm.line_col(f, 3);
    assert_eq!((end.line, end.column), (1, 4));

    // Offsets past the end clamp to the file length rather than panicking.
    let past = sm.line_col(f, 999);
    assert_eq!((past.line, past.column), (1, 4));

    assert_eq!(sm.line_count(f), 1);
}

#[test]
fn source_map_unicode_columns_count_chars() {
    let mut sm = SourceMap::new();
    // "λx" — λ is 2 bytes in UTF-8, so 'x' is at byte offset 2 but column 2.
    let f = sm.add_file("u.flint", "λx");
    let x = sm.line_col(f, 2);
    assert_eq!((x.line, x.column), (1, 2));
}

#[test]
fn source_map_line_text_and_snippet() {
    let mut sm = SourceMap::new();
    let f = sm.add_file("t.flint", "first\r\nsecond\nthird");
    // CRLF line — trailing \r is trimmed.
    assert_eq!(sm.line_text(f, 0), "first");
    assert_eq!(sm.line_text(f, 1), "second");
    assert_eq!(sm.line_text(f, 2), "third");

    // Snippet extraction over a byte range.
    let span = flint_base::Span::new(f, 7, 13); // "second"
    assert_eq!(sm.snippet(span), "second");
}

#[test]
fn source_map_mid_char_offset_does_not_panic() {
    let mut sm = SourceMap::new();
    // "λx": λ occupies bytes 0..2. Offset 1 lands inside the multibyte char.
    let f = sm.add_file("m.flint", "λx");

    // line_col floors offset 1 to the previous boundary (0), so column is 1.
    let lc = sm.line_col(f, 1);
    assert_eq!((lc.line, lc.column), (1, 1));

    // snippet over a mid-char range floors both endpoints rather than panicking.
    let span = flint_base::Span::new(f, 1, 2); // start mid-char, end at boundary
    assert_eq!(sm.snippet(span), "λ"); // start floored to 0, end stays at 2
}

#[test]
fn source_map_empty_file_has_one_line() {
    let mut sm = SourceMap::new();
    let f = sm.add_file("empty.flint", "");
    assert_eq!(sm.line_count(f), 1);
    let pos = sm.line_col(f, 0);
    assert_eq!((pos.line, pos.column), (1, 1));
    assert_eq!(sm.line_text(f, 0), "");
}

// ---- render -------------------------------------------------------------

#[test]
fn render_crlf_line_end_is_not_treated_as_multiline() {
    // "ab\r\ncd": bytes a=0 b=1 \r=2 \n=3 c=4 d=5. A span 0..3 covers "ab\r"
    // — it ends at the untrimmed line end, NOT onto the next line. The
    // truncation note must NOT appear (regression test for comparing the raw
    // span end against a \r-trimmed line length).
    let mut sm = SourceMap::new();
    let f = sm.add_file("crlf.flint", "ab\r\ncd");
    let diag = Diagnostic::new(ErrCode::Parse, Span::new(f, 0, 3), "test");
    let out = render(&diag, &sm, Style::Plain);
    assert!(
        !out.contains("span continues onto later lines"),
        "CRLF line end must not trigger the multi-line truncation note:\n{out}"
    );
}

#[test]
fn render_genuine_multiline_span_shows_truncation_note() {
    let mut sm = SourceMap::new();
    let f = sm.add_file("m.flint", "line one\nline two\n");
    // Span from the middle of line 1 into line 2.
    let diag = Diagnostic::new(ErrCode::Parse, Span::new(f, 5, 12), "test");
    let out = render(&diag, &sm, Style::Plain);
    assert!(
        out.contains("span continues onto later lines"),
        "a genuine multi-line span must show the truncation note:\n{out}"
    );
}

// ---- ErrCode inventory --------------------------------------------------

#[test]
fn err_code_inventory_is_sane() {
    // ALL must have no duplicate code strings, and severities must follow the
    // E-/W- prefix convention.
    let mut seen = HashSet::new();
    for &code in ErrCode::ALL {
        let s = code.code_str();
        assert!(
            s.starts_with("E-") || s.starts_with("W-"),
            "code {s} lacks an E-/W- prefix"
        );
        assert!(seen.insert(s), "duplicate code string: {s}");
        match code.severity() {
            Severity::Error => assert!(s.starts_with("E-")),
            Severity::Warning => assert!(s.starts_with("W-")),
        }
    }
}

#[test]
fn err_code_inventory_count() {
    // Guards against accidental additions/removals. Update deliberately when
    // the spec grows a new diagnostic.
    // 2026-07-08 revision: +E-OP-RESERVED, +E-OP-DUP (57 -> 59).
    // 2026-07-08 Batch C: -E-AMBIGUOUS-METHOD (UFCS resolution removed; a
    // method call can no longer be ambiguous) (59 -> 58).
    // M9 bundler: +W-CHUNK-GROUP-UNKNOWN (a splitting.groups entry naming a
    // module that matches nothing) (58 -> 59).
    assert_eq!(ErrCode::ALL.len(), 59, "unexpected ErrCode inventory size");

    let warnings = ErrCode::ALL
        .iter()
        .filter(|c| c.severity() == Severity::Warning)
        .count();
    assert_eq!(warnings, 9, "unexpected warning count");
}

#[test]
fn err_code_display_matches_code_str() {
    assert_eq!(ErrCode::FfiMissing.to_string(), "E-FFI-MISSING");
    assert_eq!(ErrCode::FfiExtra.to_string(), "W-FFI-EXTRA");
}

#[test]
fn err_code_severity_agrees_with_prefix() {
    // Severity is authored per variant; it must never disagree with the
    // E-/W- prefix of the code string.
    for &code in ErrCode::ALL {
        let s = code.code_str();
        match code.severity() {
            Severity::Error => assert!(s.starts_with("E-"), "{s} is Error but not E-"),
            Severity::Warning => assert!(s.starts_with("W-"), "{s} is Warning but not W-"),
        }
    }
}

#[test]
fn err_code_extensions_are_the_only_uncited() {
    // E-PARSE, E-MATCH-EXHAUST, the M4 body-type-checking family, and the M9
    // W-CHUNK-GROUP-UNKNOWN config lint are compiler extensions: the spec
    // describes the rule but assigns no code. They must be the ONLY variants
    // without a spec citation; every other code is spec-assigned.
    let uncited: Vec<&str> = ErrCode::ALL
        .iter()
        .filter(|c| !c.spec_cited())
        .map(|c| c.code_str())
        .collect();
    assert_eq!(
        uncited,
        vec![
            "E-PARSE",
            "E-MATCH-EXHAUST",
            "W-MATCH-UNREACHABLE",
            "E-TYPE-MISMATCH",
            "E-ARITY",
            "E-NO-INSTANCE",
            "E-UNKNOWN-FIELD",
            "E-LAMBDA-INFER",
            "E-PRIVATE-FIELD",
            "W-CHUNK-GROUP-UNKNOWN",
        ],
        "the compiler extensions must be exactly E-PARSE, E-MATCH-EXHAUST, and the M4 body family"
    );
}
