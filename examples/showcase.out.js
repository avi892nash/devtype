// Generated from module Showcase by DevType.
import { println } from "./std/console.js";
import { intToString, numberToString, parseInt } from "./std/number.js";
import { okOr } from "./std/option.js";
import { JsError, DevTypeRaise, normalizeRaise } from "./std/prim.ffi.js";
import { jsonParse as __ffi_jsonParse, fetchRemote as __ffi_fetchRemote } from "./Showcase.ffi.js";
import { first, fold } from "./std/array.js";
import { Ref } from "./std/ref.js";
import { sequenceAll } from "./std/effect.js";
import { asInt, asString, field } from "./std/unknown.js";

const Circle = (_0) => ({ tag: "Circle", _0 });
const Rect = (_0, _1) => ({ tag: "Rect", _0, _1 });
const Area_Shape = {
  area(self) {
    switch (self.tag) {
      case "Circle": {
        const r = self._0;
        return ((3.14159 * r) * r);
      }
      case "Rect": {
        const w = self._0, h = self._1;
        return (w * h);
      }
    }
  },
};

function totalArea($Area, shapes) {
  return fold(shapes, 0.0, (acc, s) => (acc + $Area.area(s)));
}

function totalAreaViaRef(shapes) {
  return () => {
    const acc = Ref.new(0.0)();
    sequenceAll(shapes.map((s) => (Ref.modify(acc, (n) => (n + Area_Shape.area(s))))))();
    return Ref.read(acc)();
  };
}

function parseLevel(raw) {
  const _r0 = (okOr(parseInt(raw), "not an integer"));
  if (_r0.tag === "Err") return _r0;
  const n = _r0._0;
  if (((n < 0) || (n > 10))) {
    return { tag: "Err", _0: `out of range: ${intToString(n)}` };
  } else {
    return { tag: "Ok", _0: n };
  }
}

function jsonParse(s) {
  try { return __ffi_jsonParse(s); }
  catch (e) { normalizeRaise(e); }
}
async function fetchRemote(raw) {
  try { return await __ffi_fetchRemote(raw); }
  catch (e) { normalizeRaise(e); }
}
function decodeUser(raw) {
  const _r1 = (() => {
  try {
    return { tag: "Ok", _0: jsonParse(raw) };
  } catch (_r0) {
    if (!(_r0 instanceof DevTypeRaise)) throw _r0;
    const e = _r0.value;
    return { tag: "Err", _0: e };
  }
})();
  if (_r1.tag === "Err") return _r1;
  const json = _r1._0;
  const _r2 = (okOr(asInt(field(json, "id")), new JsError("bad id")));
  if (_r2.tag === "Err") return _r2;
  const id = _r2._0;
  const _r3 = (okOr(asString(field(json, "name")), new JsError("bad name")));
  if (_r3.tag === "Err") return _r3;
  const name = _r3._0;
  return { tag: "Ok", _0: { id, name, email: { tag: "None" } } };
}

function pairSum(xs, ys) {
  const _r0 = first(xs);
  if (_r0.tag === "None") return _r0;
  const a = _r0._0;
  const _r1 = first(ys);
  if (_r1.tag === "None") return _r1;
  const b = _r1._0;
  return { tag: "Some", _0: (a + b) };
}

async function loadUser(raw) {
  const _r0 = await fetchRemote(raw);
  if (_r0.tag === "Err") return _r0;
  const user = _r0._0;
  return { tag: "Ok", _0: user };
}

function main() {
  return () => {
    const shapes = [Circle(2.0), Rect(3.0, 4.0)];
    const total = totalArea(Area_Shape, shapes);
    return println(`total area = ${numberToString(total)}`)();
  };
}

