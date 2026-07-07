// node --test suite for @flint/runtime. Pure node, no deps.
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  None,
  Some,
  Ok,
  Err,
  unit,
  fromNullable,
  toNullable,
  variant,
  recordVariant,
  JsError,
  toJsError,
  FlintPanic,
  FlintRaise,
  FlintTrustError,
  normalizeRaise,
  reifyJsError,
  panic,
  safeShow,
  okOr,
  parseInt as flintParseInt,
} from "./index.js";

test("Some/None/Ok/Err representation matches the goldens", () => {
  assert.deepEqual(Some(1), { tag: "Some", _0: 1 });
  assert.deepEqual(None, { tag: "None" });
  assert.deepEqual(Ok(2), { tag: "Ok", _0: 2 });
  assert.deepEqual(Err("e"), { tag: "Err", _0: "e" });
  assert.equal(unit, undefined);
});

test("None is a frozen shared singleton", () => {
  assert.ok(Object.isFrozen(None));
  assert.equal(None, None);
  // Same identity every reference (no per-None allocation).
  const xs = [None, None, None];
  assert.ok(xs.every((n) => n === None));
});

test("fromNullable: only null/undefined become None (document.all-style falsy stays Some)", () => {
  assert.equal(fromNullable(null).tag, "None");
  assert.equal(fromNullable(undefined).tag, "None");
  for (const falsy of [0, "", false, NaN]) {
    const o = fromNullable(falsy);
    assert.equal(o.tag, "Some");
    assert.ok(Object.is(o._0, falsy));
  }
  // A document.all-style exotic object: falsy under `==`/`Boolean`, but it is
  // NOT `=== null`/`=== undefined`, so it must be Some.
  const docAll = { get length() { return 0; } };
  assert.equal(fromNullable(docAll).tag, "Some");
});

test("toNullable inverts fromNullable on present values", () => {
  assert.equal(toNullable(Some(5)), 5);
  assert.equal(toNullable(None), undefined);
});

test("variant / recordVariant build tagged shapes", () => {
  assert.deepEqual(variant("Rect", 3, 4), { tag: "Rect", _0: 3, _1: 4 });
  assert.deepEqual(variant("Nil"), { tag: "Nil" });
  assert.deepEqual(recordVariant("Node", { value: 1, left: None, right: None }), {
    tag: "Node",
    value: 1,
    left: None,
    right: None,
  });
});

test("safeShow is total even with an evil toString / throwing getter", () => {
  const evil = {
    toString() {
      throw new Error("no");
    },
    get boom() {
      throw new Error("nope");
    },
  };
  const s = safeShow(evil);
  assert.equal(typeof s, "string");

  const evilSym = {
    [Symbol.toPrimitive]() {
      throw new Error("die");
    },
  };
  assert.equal(typeof safeShow(evilSym), "string");

  assert.equal(safeShow("hi"), "hi");
  assert.equal(safeShow(42), "42");
  assert.equal(safeShow(null), "null");
  assert.equal(safeShow(undefined), "undefined");
  assert.equal(safeShow(new JsError("boom")), "boom");
});

test("normalizeRaise re-throws FlintPanic and FlintRaise untouched (panic transparency)", () => {
  const p = new FlintPanic("crash");
  assert.throws(() => normalizeRaise(p), (e) => e === p);

  const r = new FlintRaise(new JsError("typed"));
  assert.throws(() => normalizeRaise(r), (e) => e === r);

  // A FlintTrustError is a FlintPanic subclass -> also re-thrown untouched.
  const t = new FlintTrustError("trust", null);
  assert.throws(() => normalizeRaise(t), (e) => e === t);
});

test("normalizeRaise wraps a raw JS throw into FlintRaise(JsError) with total show", () => {
  const evil = { toString() { throw new Error("no"); } };
  let caught;
  try {
    normalizeRaise(evil);
  } catch (e) {
    caught = e;
  }
  assert.ok(caught instanceof FlintRaise);
  assert.ok(caught.value instanceof JsError);
  assert.equal(typeof caught.value.message, "string");
});

test("reifyJsError re-throws panics but reifies raw failures to Err(JsError)", () => {
  const p = new FlintPanic("crash");
  assert.throws(() => reifyJsError(p), (e) => e === p);

  const r = reifyJsError(new TypeError("bad"));
  assert.equal(r.tag, "Err");
  assert.ok(r._0 instanceof JsError);
});

test("toJsError is idempotent and total", () => {
  const je = new JsError("x");
  assert.equal(toJsError(je), je);
  const fromErr = toJsError(new Error("y"));
  assert.ok(fromErr instanceof JsError);
  assert.equal(fromErr.message, "Error: y");
  assert.ok(toJsError("z") instanceof JsError);
});

test("panic raises the FlintPanic crash channel", () => {
  assert.throws(() => panic("boom"), FlintPanic);
});

test("std-backing primitives behave like their companions", () => {
  assert.deepEqual(flintParseInt("42"), { tag: "Some", _0: 42 });
  assert.deepEqual(flintParseInt("x"), { tag: "None" });
  assert.deepEqual(okOr(Some(1), "e"), { tag: "Ok", _0: 1 });
  assert.deepEqual(okOr(None, "e"), { tag: "Err", _0: "e" });
});
