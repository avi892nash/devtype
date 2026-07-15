//! Curated playground examples served by `GET /api/examples`.
//!
//! `showcase.tes` is embedded from the repo's spec corpus (single source of
//! truth); the other two are authored here and are verified to check CLEAN
//! against the current compiler by `tests/server.rs`.

use serde_json::{json, Value};

/// The spec showcase, embedded at build time from `examples/showcase.tes`.
const SHOWCASE: &str = include_str!("../../../../examples/showcase.tes");

/// A records + traits + derive demo.
const RECORDS: &str = r#"module Play.Records

// Records with exported fields, a couple of derived instances, and
// trait-driven equality via `==` (which resolves the derived `Eq`).

export type Point = { export x: Int, export y: Int }

derive impl Eq<Point>
derive impl Show<Point>

export function shifted(p: Point, dx: Int, dy: Int) -> Point =
  Point { x: p.x + dx, y: p.y + dy }

export function isOrigin(p: Point) -> Bool =
  p == Point { x: 0, y: 0 }
"#;

/// A throws / try / `?` effects demo.
const EFFECTS: &str = r#"module Play.Effects

import Std.Number (parseInt)
import Std.Option (okOr)

// `?` propagates failure in the Result channel; `okOr` turns an Option
// into a Result so it can be propagated (piped in with `|>`).

export function parseLevel(raw: String) -> Result<Int, String> {
  let n = (parseInt(raw) |> okOr("not an integer"))?
  if n < 0 or n > 10 {
    Err("out of range")
  } else {
    Ok(n)
  }
}
"#;

/// The example set, each `{ name, title, content }`.
pub fn examples_json() -> Value {
    json!([
        {
            "name": "showcase.tes",
            "title": "Showcase (spec tour)",
            "content": SHOWCASE,
        },
        {
            "name": "Records.tes",
            "title": "Records, traits & derive",
            "content": RECORDS,
        },
        {
            "name": "Effects.tes",
            "title": "throws / try / ?",
            "content": EFFECTS,
        },
    ])
}

/// The raw source of the two authored examples, exposed for the clean-check
/// integration test (`tests/server.rs`).
pub fn authored_sources() -> Vec<(&'static str, &'static str)> {
    vec![("Records.tes", RECORDS), ("Effects.tes", EFFECTS)]
}
