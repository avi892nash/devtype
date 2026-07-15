//! Scans the real std + example companions; they must scan clean (no top-level
//! shape lints). The set-comparison (extra exports) is verified elsewhere.
use devtype_base::FileId;
use devtype_ffi::scan;
use std::path::Path;

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn all_std_and_example_companions_scan_clean() {
    let base = root();
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    for dir in ["compiler/std", "examples", "examples/ffi"] {
        let d = base.join(dir);
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.to_string_lossy().ends_with(".ffi.js") {
                    files.push(p);
                }
            }
        }
    }
    assert!(files.len() >= 15, "found only {} companions", files.len());
    let mut problems = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        let sc = scan(FileId(0), &src);
        for d in &sc.lints {
            problems.push(format!(
                "{}: {} — {}",
                f.display(),
                d.code.code_str(),
                d.message
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "unexpected companion lints:\n{}",
        problems.join("\n")
    );
}
