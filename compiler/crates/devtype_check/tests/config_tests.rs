use devtype_check::Config;
use std::path::PathBuf;

#[test]
fn loads_repo_tes_json() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let (cfg, warnings) = Config::load(&root.join("devtype.json")).unwrap();
    assert_eq!(cfg.version, 1);
    assert_eq!(cfg.entries["main"].module, "App.Main");
    assert_eq!(cfg.sealed, vec!["App.Editor".to_string()]);
    assert!(cfg.aliases.contains_key("App"));
    assert!(cfg.aliases.contains_key("Std"));
    // The repo config uses only known keys.
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
}

#[test]
fn unknown_key_warns_not_errors() {
    let (cfg, warnings) = Config::from_str(
        r#"{ "version": 1, "entries": {}, "bogusKey": 42 }"#,
        PathBuf::from("."),
    )
    .unwrap();
    assert_eq!(cfg.version, 1);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].message.contains("bogusKey"));
}

#[test]
fn alias_longest_prefix_wins() {
    let (cfg, _) = Config::from_str(
        r#"{ "version": 1, "entries": {}, "aliases": { "App": "a", "App.Editor": "e" } }"#,
        PathBuf::from("/root"),
    )
    .unwrap();
    let (dir, rest) = cfg.resolve_alias("App.Editor.Mount").unwrap();
    assert!(dir.ends_with("e"));
    assert_eq!(rest, vec!["Mount"]);
    let (dir2, rest2) = cfg.resolve_alias("App.Ui").unwrap();
    assert!(dir2.ends_with("a"));
    assert_eq!(rest2, vec!["Ui"]);
}

#[test]
fn sealed_prefix_detection() {
    let (cfg, _) = Config::from_str(
        r#"{ "version": 1, "entries": {}, "sealed": ["App.Editor"] }"#,
        PathBuf::from("."),
    )
    .unwrap();
    assert_eq!(cfg.sealed_prefix_of("App.Editor.Mount"), Some("App.Editor"));
    assert_eq!(cfg.sealed_prefix_of("App.Editor"), None); // facade itself
    assert_eq!(cfg.sealed_prefix_of("App.Ui"), None);
    assert_eq!(cfg.sealed_prefix_of("App.EditorPane"), None); // not a segment prefix
}
