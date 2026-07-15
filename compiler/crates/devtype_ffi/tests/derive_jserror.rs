//! Behavioral test for the S2 cleanup: `Std.Derive`'s companion must construct
//! `DevTypeRaise(JsError(...))` (not a bare object payload), so a derived-decode
//! failure discharged in a DevType `try { ... } catch (e: JsError) { ... }` block
//! sees a proper `JsError`. Runs the real `Prim`/`Derive` companions under node.

use std::path::Path;
use std::process::Command;

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn derive_decode_failure_carries_a_jserror() {
    let std_dir = repo_root().join("compiler/std");
    let tmp = std::env::temp_dir().join(format!("devtype_ffi_derive_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    // Deploy the companions under their lowercase runtime names (the import in
    // Derive.ffi.js targets `./prim.ffi.js`).
    std::fs::copy(std_dir.join("Prim.ffi.js"), tmp.join("prim.ffi.js")).unwrap();
    std::fs::copy(std_dir.join("Derive.ffi.js"), tmp.join("derive.ffi.js")).unwrap();

    let driver = r#"
import { decodeField, failDecode } from "./derive.ffi.js";
import { JsError, DevTypeRaise } from "./prim.ffi.js";

function probe(f) {
  try { f(); return "no-throw"; }
  catch (e) {
    if (!(e instanceof DevTypeRaise)) return "not-raise:" + (e && e.constructor && e.constructor.name);
    const v = e.value;
    if (!(v instanceof JsError)) return "payload-not-jserror:" + (v && v.constructor && v.constructor.name);
    if (typeof v.message !== "string") return "no-message";
    return "ok:" + v.message;
  }
}

console.log(JSON.stringify({
  missing_field: probe(() => decodeField({}, "port")),
  fail_decode:   probe(() => failDecode("boom")),
}));
"#;
    std::fs::write(tmp.join("driver.mjs"), driver).unwrap();

    let out = Command::new("node")
        .arg(tmp.join("driver.mjs"))
        .output()
        .expect("node must be installed for the FFI semantic gate");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        out.status.success(),
        "node failed.\nSTDOUT:{stdout}\nSTDERR:{stderr}"
    );
    let _ = std::fs::remove_dir_all(&tmp);

    assert!(
        stdout.contains("\"missing_field\":\"ok:missing field: port\""),
        "decodeField payload was not a proper JsError: {stdout}"
    );
    assert!(
        stdout.contains("\"fail_decode\":\"ok:boom\""),
        "failDecode payload was not a proper JsError: {stdout}"
    );
}
