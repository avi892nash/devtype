//! Golden-convergence check: emit examples/showcase.dt and assert the
//! EFFECT-FREE decls (enum Shape ctors, impl Area dictionary + match, totalArea
//! with the |>-reassociated fold call) match the shapes in
//! examples/showcase.out.js. Byte-golden matching is slice B's exit.

use std::path::PathBuf;

use devtype_base::Interner;
use devtype_check::{analyze, check_types, Config};
use devtype_codegen::emit_module;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn showcase_effect_free_decls_converge() {
    let cfg = Config::load(&repo_root().join("devtype.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![
        repo_root().join("examples"),
        repo_root().join("compiler/std"),
    ];
    let a = analyze(&cfg, &roots, &interner);
    let ti = check_types(&a, &interner);
    let mid = *a.graph.by_path.get("Showcase").unwrap();
    let js = emit_module(&a, &ti, &interner, mid);

    // enum Shape -> tagged constructors (exact golden shape).
    assert!(
        js.contains(r#"const Circle = (_0) => ({ tag: "Circle", _0 });"#),
        "{js}"
    );
    assert!(
        js.contains(r#"const Rect = (_0, _1) => ({ tag: "Rect", _0, _1 });"#),
        "{js}"
    );
    // impl Area<Shape> -> dictionary + switch/case match.
    assert!(js.contains("const Area_Shape = {"), "{js}");
    assert!(js.contains("switch (self.tag) {"), "{js}");
    assert!(js.contains(r#"case "Circle": {"#), "{js}");
    assert!(js.contains("const w = self._0, h = self._1;"), "{js}");
    // totalArea: `shapes |> fold(0.0, f)` inlines to `fold(shapes, 0.0, f)`.
    assert!(js.contains("fold(shapes, 0.0, (acc, s) =>"), "{js}");
    // record-TYPE construction has NO tag (User is a record type).
    assert!(js.contains("email: { tag: \"None\" }"), "{js}");
    assert!(
        !js.contains(r#"tag: "User""#),
        "record type must not be tagged:\n{js}"
    );
}
