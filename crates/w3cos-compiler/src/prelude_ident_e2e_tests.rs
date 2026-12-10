//! Bindings named after Rust prelude items must not shadow the unqualified
//! `Ok` / `Err` / `Some` / `None` that generated frames match on, including
//! when another module imports them.

use crate::cjs_e2e_tests::{compile_and_run, write_fixture};
use crate::esm_codegen::{try_generate_split_with_bodies_and_css, try_generate_with_bodies};
use crate::esm_resolver::{EsmBundle, EsmResolver};

#[test]
fn prelude_named_exports_compile_and_keep_their_js_names() {
    let root = write_fixture(
        "w3cos_prelude_idents",
        &[
            ("package.json", r#"{"name":"app"}"#),
            (
                "values.js",
                r#"
export function Ok(e, t) { return e + t; }
export function Err(e) { return e; }
export function Some(v) { return v; }
export function None() { return 0; }
try { Ok(0, 0); } catch (e) {}
"#,
            ),
            (
                "main.js",
                r#"
import { Ok, Err, Some, None } from "./values.js";
function check() {
  try {
    return [Ok.name, Ok(1, 2), Err("x"), Some(4), None(), String(1)].join(":");
  } catch (e) {
    return "threw:" + e;
  }
}
console.log(check());
"#,
            ),
        ],
    );
    let entry = root.join("main.js");
    let resolver = EsmResolver::new(&root);
    let parsed = resolver
        .parse_graph_from_entry(&entry)
        .unwrap_or_else(|error| panic!("graph: {error:#}"));
    let bundle = EsmBundle::build(
        &parsed,
        &resolver,
        &resolver.resolve_entry(&entry).unwrap().path,
    );
    let code = try_generate_with_bodies(&bundle).unwrap_or_else(|error| panic!("codegen: {error}"));
    for name in ["Ok", "Err", "Some", "None"] {
        assert!(
            code.contains(&format!(" as {name}_;")),
            "missing escaped alias for {name}: {code}"
        );
        assert!(
            !code.contains(&format!(" as {name};")),
            "bare prelude alias for {name} still shadows Result/Option: {code}"
        );
        assert!(
            code.contains(&format!("named_constructor_function(\"{name}\"")),
            "JS function name {name} must stay the source spelling: {code}"
        );
    }
    assert!(
        code.contains("_Ok_ as Ok_;") && code.contains("_Ok__value as Ok__value;"),
        "definition and value alias must share the escaped spelling: {code}"
    );
    assert!(
        code.contains("::m") && code.contains("_Ok_ as Ok_;"),
        "cross-module import must use the escaped alias: {code}"
    );

    // Split segments copy the same module text. A tiny budget puts the
    // importer and the exporter in different crates; both must spell `Ok_`.
    let split = try_generate_split_with_bodies_and_css(&bundle, &[], 64)
        .unwrap_or_else(|error| panic!("split: {error}"));
    assert!(
        split.segments.len() >= 2,
        "expected the importer and exporter to land in different segments, got {}",
        split.segments.len()
    );
    let joined = split
        .segments
        .iter()
        .map(|segment| segment.code.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains(" as Ok_;") && !joined.contains(" as Ok;"),
        "split segments must keep the escaped alias: {joined}"
    );

    let lines = compile_and_run(&root, &entry, "w3cos_prelude_idents");
    assert_eq!(lines, vec!["Ok:3:x:4:0:1".to_string()]);
    std::fs::remove_dir_all(root).ok();
}
