//! Unification unit suite (M4 slice A): ctors, functions, tuples, records
//! (closed/open combinations), the occurs check, and mismatch shapes. Uses raw
//! `DefId`s / `Symbol`s — no resolver needed.

use devtype_base::{DefId, Interner, Symbol};
use devtype_types::ty::{unify, Ty, TyVarId, TypeErrorKind, Unifier};

fn d(n: u32) -> DefId {
    DefId(n)
}
fn v(n: u32) -> Ty {
    Ty::Var(TyVarId(n))
}
fn c0(n: u32) -> Ty {
    Ty::ctor0(d(n))
}

const INT: u32 = 100;
const STRING: u32 = 101;
const OPTION: u32 = 102;
const RESULT: u32 = 103;

fn sym(i: &Interner, s: &str) -> Symbol {
    i.intern(s)
}

#[test]
fn ctor_same_head_unifies_args() {
    // Option<t0> ~ Option<Int>  =>  t0 := Int
    let a = Ty::ctor(d(OPTION), vec![v(0)]);
    let b = Ty::ctor(d(OPTION), vec![c0(INT)]);
    let s = unify(&a, &b).unwrap();
    assert_eq!(s.apply(&v(0)), c0(INT));
}

#[test]
fn ctor_different_head_mismatch() {
    let a = c0(INT);
    let b = c0(STRING);
    let e = unify(&a, &b).unwrap_err();
    assert!(matches!(e.kind, TypeErrorKind::Mismatch { .. }));
}

#[test]
fn ctor_arity_mismatch() {
    let a = Ty::ctor(d(RESULT), vec![c0(INT)]);
    let b = Ty::ctor(d(RESULT), vec![c0(INT), c0(STRING)]);
    let e = unify(&a, &b).unwrap_err();
    assert!(matches!(e.kind, TypeErrorKind::Arity { .. }));
}

#[test]
fn var_binds_both_directions() {
    assert_eq!(unify(&v(0), &c0(INT)).unwrap().apply(&v(0)), c0(INT));
    assert_eq!(unify(&c0(INT), &v(0)).unwrap().apply(&v(0)), c0(INT));
}

#[test]
fn occurs_check_rejects_infinite_type() {
    // t0 ~ Option<t0>  =>  occurs failure
    let a = v(0);
    let b = Ty::ctor(d(OPTION), vec![v(0)]);
    let e = unify(&a, &b).unwrap_err();
    assert!(matches!(e.kind, TypeErrorKind::Occurs { .. }));
}

#[test]
fn fn_throws_presence_must_match() {
    let pure = Ty::Fn {
        params: vec![c0(INT)],
        ret: Box::new(c0(STRING)),
        throws: None,
    };
    let throwing = Ty::Fn {
        params: vec![c0(INT)],
        ret: Box::new(c0(STRING)),
        throws: Some(Box::new(c0(INT))),
    };
    let e = unify(&pure, &throwing).unwrap_err();
    assert!(matches!(e.kind, TypeErrorKind::ThrowsPresence { .. }));
    // Same throws type unifies fine.
    assert!(unify(&throwing, &throwing).is_ok());
}

#[test]
fn fn_arity_mismatch() {
    let a = Ty::Fn {
        params: vec![c0(INT)],
        ret: Box::new(c0(INT)),
        throws: None,
    };
    let b = Ty::Fn {
        params: vec![c0(INT), c0(INT)],
        ret: Box::new(c0(INT)),
        throws: None,
    };
    assert!(matches!(
        unify(&a, &b).unwrap_err().kind,
        TypeErrorKind::Arity { .. }
    ));
}

#[test]
fn tuple_unifies_elementwise() {
    let a = Ty::Tuple(vec![v(0), c0(STRING)]);
    let b = Ty::Tuple(vec![c0(INT), v(1)]);
    let s = unify(&a, &b).unwrap();
    assert_eq!(s.apply(&v(0)), c0(INT));
    assert_eq!(s.apply(&v(1)), c0(STRING));
}

fn rec(i: &Interner, fields: &[(&str, Ty)], row: Option<u32>) -> Ty {
    let fs: Vec<(Symbol, Ty)> = fields.iter().map(|(n, t)| (sym(i, n), t.clone())).collect();
    Ty::record(fs, row.map(TyVarId), i)
}

#[test]
fn record_closed_closed_exact() {
    let i = Interner::new();
    let a = rec(&i, &[("x", c0(INT)), ("y", c0(STRING))], None);
    let b = rec(&i, &[("y", c0(STRING)), ("x", c0(INT))], None);
    assert!(unify(&a, &b).is_ok());
}

#[test]
fn record_closed_closed_extra_field_fails() {
    let i = Interner::new();
    let a = rec(&i, &[("x", c0(INT)), ("y", c0(STRING))], None);
    let b = rec(&i, &[("x", c0(INT))], None);
    let e = unify(&a, &b).unwrap_err();
    assert!(matches!(
        e.kind,
        TypeErrorKind::MissingField { .. } | TypeErrorKind::ExtraField { .. }
    ));
}

#[test]
fn record_closed_open_binds_rest_into_row() {
    // { x: Int, y: String }  ~  { x: Int | r }   =>   r := { y: String }
    let i = Interner::new();
    let closed = rec(&i, &[("x", c0(INT)), ("y", c0(STRING))], None);
    let open = rec(&i, &[("x", c0(INT))], Some(0));
    let s = unify(&closed, &open).unwrap();
    let bound = s.apply(&v(0));
    match bound {
        Ty::Record { fields, row } => {
            assert!(row.is_none());
            assert_eq!(fields.len(), 1);
            assert_eq!(i.resolve(fields[0].0).as_ref(), "y");
        }
        other => panic!("expected row bound to a record, got {other:?}"),
    }
}

#[test]
fn record_open_closed_missing_field_fails() {
    // open pattern requires a field the closed record lacks.
    let i = Interner::new();
    let open = rec(&i, &[("z", c0(INT))], Some(0));
    let closed = rec(&i, &[("x", c0(INT))], None);
    assert!(matches!(
        unify(&open, &closed).unwrap_err().kind,
        TypeErrorKind::MissingField { .. }
    ));
}

#[test]
fn record_open_open_merges_with_fresh_row() {
    // { x: Int | r1 }  ~  { y: String | r2 }
    let i = Interner::new();
    let a = rec(&i, &[("x", c0(INT))], Some(0));
    let b = rec(&i, &[("y", c0(STRING))], Some(1));
    let s = unify(&a, &b).unwrap();
    // Applying to `a` should now reveal `y`, and to `b` reveal `x`.
    let za = s.apply(&a);
    let zb = s.apply(&b);
    for z in [&za, &zb] {
        if let Ty::Record { fields, .. } = z {
            let names: Vec<String> = fields
                .iter()
                .map(|(n, _)| i.resolve(*n).to_string())
                .collect();
            assert!(names.contains(&"x".to_string()));
            assert!(names.contains(&"y".to_string()));
        } else {
            panic!("expected record");
        }
    }
}

#[test]
fn record_field_mismatch_reports_path() {
    let i = Interner::new();
    let a = rec(&i, &[("x", c0(INT))], None);
    let b = rec(&i, &[("x", c0(STRING))], None);
    let e = unify(&a, &b).unwrap_err();
    assert_eq!(e.path.len(), 1);
    assert_eq!(i.resolve(e.path[0]).as_ref(), "x");
}

#[test]
fn error_unifies_with_anything() {
    assert!(unify(&Ty::Error, &c0(INT)).is_ok());
    assert!(unify(&c0(INT), &Ty::Error).is_ok());
}

#[test]
fn unifier_reused_accumulates() {
    let mut u = Unifier::new(10);
    u.unify(&v(0), &c0(INT)).unwrap();
    u.unify(&v(1), &v(0)).unwrap();
    let s = u.into_subst();
    assert_eq!(s.apply(&v(1)), c0(INT));
}
