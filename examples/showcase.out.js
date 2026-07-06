// Compiled from examples/showcase.flint  (illustrative output)
// Hand-readable ES module. No runtime magic: tagged objects + plain functions.
// The ONLY try/catch is inside the generated Except binding wrapper below.

import { first, fold } from "./std/array.js";
import { Ref } from "./std/ref.js";
import { JsError, FlintPanic, normalizeRaise, FlintRaise, okOr, parseInt, intToString,
         numberToString, println, fetchRemote } from "./runtime.js";

// enum Shape  ->  tagged constructors
const Circle = (_0) => ({ tag: "Circle", _0 });
const Rect = (_0, _1) => ({ tag: "Rect", _0, _1 });

// impl Area<Shape>  ->  a dictionary
const Area_Shape = {
  area(self) {
    switch (self.tag) {
      case "Circle": { const r = self._0; return 3.14159 * r * r; }
      case "Rect":   { const w = self._0, h = self._1; return w * h; }
    }
  },
};

// function totalArea<T: Area>(...)  ->  pure fold; dictionary passed explicitly.
// No `let`/reassignment — the accumulator is fold's parameter.
function totalArea($Area, shapes) {
  return fold(shapes, 0.0, (acc, s) => acc + $Area.area(s));
}

// function totalAreaViaRef : Effect<Number>  ->  ONE thunk, sequential statements
// (normative do-block-over-Effect lowering). `Ref` is the ONLY place a JS
// `let` + reassignment is emitted, and only inside an Effect.
function totalAreaViaRef(shapes) {
  return () => {
    const acc = Ref.new(0.0)();                 // run Effect<Ref<Number>>
    for (const s of shapes) {
      Ref.modify(acc, (n) => n + Area_Shape.area(s))();   // run Effect<Unit>
    }
    return Ref.read(acc)();                      // run Effect<Number>
  };
}

// function parseLevel  ->  `?` becomes check-and-early-return
function parseLevel(raw) {
  const _r0 = okOr(parseInt(raw), "not an integer");
  if (_r0.tag === "Err") return _r0;
  const n = _r0._0;
  if (n < 0 || n > 10) {
    return { tag: "Err", _0: `out of range: ${intToString(n)}` };
  } else {
    return { tag: "Ok", _0: n };
  }
}

// foreign function jsonParse -> Json throws JsError: the glue NORMALIZES —
// raw JS throws become the typed channel (FlintRaise(JsError)); FlintPanic
// re-propagates untouched.
function jsonParse(s) {
  try { return JSON.parse(s); }
  catch (e) { normalizeRaise(e); }
}

// function decodeUser: `(try jsonParse(raw))?` — the try expression is ONE
// inline catch fence (FlintRaise only), then ordinary `?` early-returns
function decodeUser(raw) {
  let _j;
  try { _j = { tag: "Ok", _0: jsonParse(raw) }; }
  catch (e) {
    if (!(e instanceof FlintRaise)) throw e;
    _j = { tag: "Err", _0: e.value };
  }
  if (_j.tag === "Err") return _j;
  const json = _j._0;

  const _r1 = okOr(json.field("id").asInt(), new JsError("bad id"));
  if (_r1.tag === "Err") return _r1;
  const id = _r1._0;

  const _r2 = okOr(json.field("name").asString(), new JsError("bad name"));
  if (_r2.tag === "Err") return _r2;
  const name = _r2._0;

  return { tag: "Ok", _0: { id, name, email: { tag: "None" } } };
}

// function pairSum  ->  do block over Option: flat early-return form (NORMATIVE,
// not an optimization pass)
function pairSum(xs, ys) {
  const _a = first(xs);
  if (_a.tag === "None") return _a;
  const a = _a._0;
  const _b = first(ys);
  if (_b.tag === "None") return _b;
  const b = _b._0;
  return { tag: "Some", _0: a + b };
}

// async function loadUser -> Except<User>  ->  async function; `?` still
// early-returns Err. fetchRemote is a statically-known async binding in run
// position: direct native await. Flint async fns resolve with Err — they
// reject only on FlintPanic (a crash in flight).
async function loadUser(raw) {
  const _u = await fetchRemote(raw);
  if (_u.tag === "Err") return _u;
  const user = _u._0;
  return { tag: "Ok", _0: user };
}

// function main : Effect<Unit>  ->  a thunk; Unit-typed trailing expression =>
// the thunk returns undefined (Unit erasure — normative)
function main() {
  return () => {
    const shapes = [Circle(2.0), Rect(3.0, 4.0)];
    const total = totalArea(Area_Shape, shapes);
    println(`total area = ${numberToString(total)}`);
  };
}

export { Circle, Rect, totalArea, totalAreaViaRef, parseLevel, decodeUser, pairSum, loadUser, main };
