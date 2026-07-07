//! Integration tests driving the router functions directly (no TCP), plus a
//! clean-check of the authored examples.

use std::path::PathBuf;

use flint_playground::compile::Context;
use flint_playground::server::Router;
use serde_json::{json, Value};

fn std_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../std")
}
fn config_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../flint.json")
}

fn router() -> Router {
    Router::new(Context::new(std_root(), &config_path()))
}

fn post_compile(r: &Router, files: Value) -> (u16, Value) {
    let body = serde_json::to_vec(&json!({ "files": files })).unwrap();
    let resp = r.handle("POST", "/api/compile", &body);
    let v: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
    (resp.status, v)
}

fn diags(v: &Value) -> &Vec<Value> {
    v["diagnostics"].as_array().unwrap()
}

#[test]
fn clean_single_file_succeeds_with_interface() {
    let r = router();
    let (status, v) = post_compile(
        &r,
        json!([{
            "name": "Main.flint",
            "content": "module Play.Main\n\nexport function greet(name: String) -> String = \"hi, \" ++ name\n"
        }]),
    );
    assert_eq!(status, 200);
    assert_eq!(v["success"], json!(true), "resp: {v}");
    assert!(diags(&v).is_empty(), "expected no diagnostics: {v}");
    let ifaces = v["interfaces"].as_array().unwrap();
    assert_eq!(ifaces.len(), 1, "one user module interface: {v}");
    assert_eq!(ifaces[0]["module"], json!("Play.Main"));
    assert!(
        ifaces[0]["fli"].as_str().unwrap().contains("greet"),
        "interface should mention greet: {v}"
    );
    // A clean compile also carries emitted JS for the user module.
    let js = v["js"].as_array().unwrap();
    assert_eq!(js.len(), 1, "one user module JS: {v}");
    assert_eq!(js[0]["module"], json!("Play.Main"));
    let code = js[0]["code"].as_str().unwrap();
    assert!(
        code.contains("function greet(name)") && code.contains("export { greet };"),
        "emitted JS should define and export greet: {code}"
    );
}

#[test]
fn errors_yield_no_js_output() {
    let r = router();
    let src =
        "module Play.Main\nimport Std.String (length)\nexport function f() -> Int = length(42)\n";
    let (status, v) = post_compile(&r, json!([{ "name": "Main.flint", "content": src }]));
    assert_eq!(status, 200);
    assert_eq!(v["success"], json!(false));
    assert!(
        v["js"].as_array().unwrap().is_empty(),
        "no JS is emitted for a failing check: {v}"
    );
}

#[test]
fn type_error_reports_structured_diagnostic() {
    let r = router();
    // `length` takes a String; passing 42 is a type mismatch on `42`.
    let src =
        "module Play.Main\nimport Std.String (length)\nexport function f() -> Int = length(42)\n";
    let (status, v) = post_compile(&r, json!([{ "name": "Main.flint", "content": src }]));
    assert_eq!(status, 200);
    assert_eq!(v["success"], json!(false));
    let ds = diags(&v);
    let mismatch = ds
        .iter()
        .find(|d| d["code"] == json!("E-TYPE-MISMATCH"))
        .unwrap_or_else(|| panic!("no E-TYPE-MISMATCH in {v}"));
    // The span points at `42` on line 3.
    assert_eq!(mismatch["file"], json!("Main.flint"));
    assert_eq!(mismatch["line"], json!(3), "diag: {mismatch}");
    let col = mismatch["col"].as_u64().unwrap();
    let expected_col = (src.lines().nth(2).unwrap().find("42").unwrap() + 1) as u64;
    assert_eq!(col, expected_col, "column should point at `42`: {mismatch}");
    assert!(mismatch["rendered"]
        .as_str()
        .unwrap()
        .contains("E-TYPE-MISMATCH"));
}

#[test]
fn multi_file_import_between_user_modules() {
    let r = router();
    let lib = "module Play.Lib\n\nexport function double(n: Int) -> Int = n + n\n";
    let main = "module Play.Main\nimport Play.Lib (double)\n\nexport function quad(n: Int) -> Int = double(double(n))\n";
    let (status, v) = post_compile(
        &r,
        json!([
            { "name": "Lib.flint", "content": lib },
            { "name": "Main.flint", "content": main },
        ]),
    );
    assert_eq!(status, 200);
    assert_eq!(
        v["success"],
        json!(true),
        "cross-module import should check clean: {v}"
    );
    let modules: Vec<String> = v["interfaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["module"].as_str().unwrap().to_string())
        .collect();
    assert!(modules.contains(&"Play.Lib".to_string()));
    assert!(modules.contains(&"Play.Main".to_string()));
}

#[test]
fn malformed_json_is_400() {
    let r = router();
    let resp = r.handle("POST", "/api/compile", b"{ this is not json ");
    assert_eq!(resp.status, 400);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(v["error"].as_str().unwrap().contains("invalid JSON"));
}

#[test]
fn missing_files_field_is_400() {
    let r = router();
    let resp = r.handle("POST", "/api/compile", br#"{"nope":1}"#);
    assert_eq!(resp.status, 400);
}

#[test]
fn oversized_body_is_rejected() {
    let r = router();
    let big = vec![b'x'; flint_playground::server::MAX_BODY + 1];
    let resp = r.handle("POST", "/api/compile", &big);
    assert_eq!(resp.status, 413);
}

#[test]
fn unknown_path_is_404() {
    let r = router();
    let resp = r.handle("GET", "/nope", b"");
    assert_eq!(resp.status, 404);
}

#[test]
fn index_and_examples_served() {
    let r = router();
    let idx = r.handle("GET", "/", b"");
    assert_eq!(idx.status, 200);
    assert!(String::from_utf8_lossy(&idx.body).contains("Flint Playground"));

    let ex = r.handle("GET", "/api/examples", b"");
    assert_eq!(ex.status, 200);
    let v: Value = serde_json::from_slice(&ex.body).unwrap();
    assert!(
        v.as_array().unwrap().len() >= 3,
        "at least showcase + 2 authored"
    );
}

#[test]
fn tokens_endpoint_returns_stream() {
    let r = router();
    let body = json!({ "content": "module Play.Main\n" });
    let resp = r.handle(
        "POST",
        "/api/tokens",
        serde_json::to_vec(&body).unwrap().as_slice(),
    );
    assert_eq!(resp.status, 200);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    let toks = v["tokens"].as_array().unwrap();
    assert_eq!(toks[0]["kind"], json!("Module"));
    assert_eq!(toks[0]["line"], json!(1));
}

#[test]
fn deep_nesting_does_not_crash_server() {
    // ~5000 nested parens: the big-stack driver yields a clean E-PARSE rather
    // than aborting, and the router returns a normal response.
    let r = router();
    let src = format!(
        "module Play.Main\nexport function f() -> Int = {}1{}\n",
        "(".repeat(5000),
        ")".repeat(5000)
    );
    let (status, v) = post_compile(&r, json!([{ "name": "Main.flint", "content": src }]));
    assert_eq!(status, 200);
    assert_eq!(v["success"], json!(false));
    assert!(
        diags(&v).iter().any(|d| d["code"] == json!("E-PARSE")),
        "resp: {v}"
    );
}

#[test]
fn authored_examples_check_clean() {
    let r = router();
    for (name, content) in flint_playground::examples::authored_sources() {
        let (status, v) = post_compile(&r, json!([{ "name": name, "content": content }]));
        assert_eq!(status, 200);
        assert_eq!(
            v["success"],
            json!(true),
            "authored example `{name}` must check clean; diagnostics: {}",
            v["diagnostics"]
        );
    }
}
