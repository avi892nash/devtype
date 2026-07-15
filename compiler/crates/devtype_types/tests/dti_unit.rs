use devtype_base::{FileId, Interner};
use devtype_syntax::parse_file;

fn derive(src: &str, sealed: bool) -> String {
    let i = Interner::new();
    let pr = parse_file(src, &i, FileId(0));
    assert!(pr.diags.is_empty(), "parse: {:?}", pr.diags);
    devtype_types::derive_interface(&pr.ast, &i, &pr.root, sealed)
}

#[test]
fn abstract_record_when_no_field_exported() {
    let out = derive(
        "module M\nexport type Acct = { id: Int, balance: Int }\n",
        false,
    );
    assert!(out.contains("export type Acct\n"), "{out}");
    assert!(
        !out.contains("balance"),
        "abstract type must hide fields: {out}"
    );
}

#[test]
fn transparent_record_keeps_exported_fields() {
    let out = derive(
        "module M\nexport type D = { export id: Int, hidden: String }\n",
        false,
    );
    assert!(out.contains("export type D = { export id: Int"), "{out}");
    assert!(!out.contains("hidden"), "non-exported field hidden: {out}");
}

#[test]
fn abstract_enum_when_no_variant_exported() {
    let out = derive(
        "module M\nexport enum V<T> { Valid(T), Invalid(String) }\n",
        false,
    );
    assert!(out.contains("export enum V<T>\n"), "{out}");
    assert!(
        !out.contains("Valid"),
        "abstract enum hides variants: {out}"
    );
}

#[test]
fn private_decls_absent() {
    let out = derive(
        "module M\nfunction priv() -> Int = 1\nexport function pub() -> Int = 2\n",
        false,
    );
    assert!(out.contains("export function pub"), "{out}");
    assert!(!out.contains("priv"), "private decl must be absent: {out}");
}

#[test]
fn sealed_flag_line() {
    let out = derive("module M\nexport function f() -> Int = 1\n", true);
    assert!(out.contains("\nsealed\n"), "sealed marker: {out}");
    // Round-trips with the seal bit preserved.
    let i = Interner::new();
    let iface = devtype_types::parse_interface(&out, &i).unwrap();
    assert!(iface.sealed);
    assert_eq!(iface.render(), out);
}

#[test]
fn async_and_throws_preserved() {
    let out = derive(
        "module M\nexport async function g(x: Int) -> Int throws JsError = x\n",
        false,
    );
    assert!(
        out.contains("export async function g(x: Int) -> Int throws JsError"),
        "{out}"
    );
}

#[test]
fn sealed_marker_only_valid_as_first_line() {
    // A `sealed` marker as the first non-blank line after the header is the
    // seal bit (blank lines between header and marker are fine).
    let i = Interner::new();
    let (ok, sealed) = devtype_syntax::parse_interface(
        "interface M\n\nsealed\n\nexport let x: Int\n",
        &i,
        FileId(0),
    );
    assert!(sealed, "leading `sealed` sets the seal bit");
    assert!(ok.diags.is_empty(), "clean: {:?}", ok.diags);

    // A bare `sealed` line elsewhere is a parse error, not a seal marker.
    let (bad, sealed2) = devtype_syntax::parse_interface(
        "interface M\n\nexport let x: Int\nsealed\n",
        &i,
        FileId(0),
    );
    assert!(!sealed2, "misplaced `sealed` does not set the bit");
    assert!(
        bad.diags.iter().any(|d| d.message.contains("sealed")),
        "misplaced `sealed` must be a parse error: {:?}",
        bad.diags
    );
}

#[test]
fn hash_is_stable() {
    let a = devtype_types::interface_hash("interface M\n");
    let b = devtype_types::interface_hash("interface M\n");
    assert_eq!(a, b);
    assert_ne!(a, devtype_types::interface_hash("interface N\n"));
}
