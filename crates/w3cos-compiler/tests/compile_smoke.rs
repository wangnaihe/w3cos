//! Compile-smoke: every `examples/*` app and the LogiDesk native app must transpile.

use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn discover_apps(dir: &Path) -> Vec<PathBuf> {
    let mut apps = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return apps;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        for name in ["app.tsx", "app.ts"] {
            let app = path.join(name);
            if app.is_file() {
                apps.push(app);
            }
        }
    }
    apps.sort();
    apps
}

/// Grouped `Style` properties that generated apps must assign through setters.
const GROUPED_STYLE_FIELDS: &[&str] = &[
    "align_content",
    "align_items",
    "align_self",
    "animation",
    "background_attachment",
    "background_blend_mode",
    "background_clip",
    "background_image",
    "background_origin",
    "background_position",
    "background_repeat",
    "background_size",
    "border_bottom_color",
    "border_bottom_left_radius",
    "border_bottom_right_radius",
    "border_bottom_width",
    "border_color",
    "border_left_color",
    "border_left_width",
    "border_radius",
    "border_right_color",
    "border_right_width",
    "border_spacing_x",
    "border_spacing_y",
    "border_top_color",
    "border_top_left_radius",
    "border_top_right_radius",
    "border_top_width",
    "border_width",
    "bottom",
    "box_shadow",
    "box_shadows",
    "box_sizing",
    "column_count",
    "column_fill",
    "column_gap",
    "column_width",
    "contain",
    "cursor",
    "filter",
    "flex_basis",
    "flex_direction",
    "flex_grow",
    "flex_shrink",
    "flex_wrap",
    "font_variant",
    "gap",
    "grid_column",
    "grid_template_columns",
    "justify_content",
    "justify_items",
    "justify_self",
    "left",
    "letter_spacing",
    "max_height",
    "max_width",
    "min_height",
    "min_width",
    "order",
    "outline_color",
    "outline_style",
    "outline_width",
    "overflow",
    "overflow_x",
    "overflow_y",
    "overscroll_behavior",
    "pointer_events",
    "right",
    "row_gap",
    "scroll_initial_target",
    "scroll_marker_group",
    "text_align",
    "text_decoration",
    "text_indent",
    "text_overflow",
    "text_transform",
    "top",
    "transform",
    "transition",
    "user_select",
    "visibility",
    "white_space",
    "will_change",
    "word_break",
    "z_index",
];

fn assert_ui_rust_output(rust: &str, app: &Path) {
    assert!(
        rust.contains("fn build_ui()"),
        "{} missing build_ui",
        app.display()
    );
    assert!(
        rust.contains("w3cos_runtime::run_app"),
        "{} missing run_app entry",
        app.display()
    );
    assert_generated_style_uses_accessors(rust, app);
}

fn style_struct_literals(rust: &str) -> Vec<&str> {
    let mut literals = Vec::new();
    let mut rest = rust;
    while let Some(start) = rest.find("Style {") {
        let candidate = &rest[start..];
        let mut depth = 0usize;
        let mut end = None;
        for (index, ch) in candidate.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = Some(index + ch.len_utf8());
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            break;
        };
        literals.push(&candidate[..end]);
        rest = &candidate[end..];
    }
    literals
}

fn top_level_style_fields(literal: &str) -> Vec<&str> {
    let inner = literal
        .strip_prefix("Style {")
        .and_then(|body| body.strip_suffix('}'))
        .unwrap_or(literal);
    let mut fields = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in inner.char_indices() {
        match ch {
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                fields.push(inner[start..index].trim());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        fields.push(tail);
    }
    fields
        .into_iter()
        .filter_map(|entry| entry.split_once(':').map(|(name, _)| name.trim()))
        .filter(|name| *name != "..Style::default" && !name.starts_with(".."))
        .collect()
}

fn assert_generated_style_uses_accessors(rust: &str, app: &Path) {
    for literal in style_struct_literals(rust) {
        for name in top_level_style_fields(literal) {
            assert!(
                !GROUPED_STYLE_FIELDS.contains(&name),
                "{} still assigns grouped Style field `{name}` in generated Style literal:\n{literal}",
                app.display()
            );
        }
    }
}

fn assert_general_ts_output(rust: &str, app: &Path) {
    assert!(rust.contains("fn main()"), "{} missing main", app.display());
}

/// Examples whose TSX parser currently fails (tracked gaps).
const KNOWN_PARSE_GAPS: &[&str] = &["adaptive-layout"];

#[test]
fn all_examples_compile_to_rust() {
    let root = workspace_root();
    let examples = root.join("examples");
    let apps = discover_apps(&examples);
    assert!(
        apps.len() >= 19,
        "expected >=19 example apps under examples/, found {}",
        apps.len()
    );

    let mut compiled = 0usize;
    let mut gaps = 0usize;

    for app in &apps {
        let example_name = app
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let source =
            std::fs::read_to_string(app).unwrap_or_else(|e| panic!("read {}: {e}", app.display()));
        let result = w3cos_compiler::compile_to_rust(&source);

        if KNOWN_PARSE_GAPS.contains(&example_name.as_str()) {
            if result.is_err() {
                gaps += 1;
                eprintln!("known parse gap (JSX comments): {}", app.display());
                continue;
            }
        }

        let rust = result.unwrap_or_else(|e| panic!("compile {}: {e}", app.display()));
        if app.extension().is_some_and(|e| e == "ts") {
            assert_general_ts_output(&rust, app);
        } else {
            assert_ui_rust_output(&rust, app);
        }
        compiled += 1;
    }

    assert!(
        compiled >= 15,
        "expected at least 15 compiled examples, got {compiled}"
    );
    assert_eq!(
        gaps,
        KNOWN_PARSE_GAPS.len(),
        "expected all known-gap examples to fail parse until JSX comment support lands"
    );
}

fn stub_runtime_for_style_check(rust: &str) -> String {
    format!(
        "{rust}

mod w3cos_runtime {{
    pub fn run_app(_builder: fn() -> w3cos_std::Component) -> Result<(), &'static str> {{
        Ok(())
    }}
    pub mod state {{
        pub fn register_signal_name(_name: &str) {{}}
        pub fn ensure_signals(init: impl FnOnce()) {{
            init();
        }}
        pub fn get_signal(_id: usize) -> i64 {{
            0
        }}
        pub fn get_signal_text(_id: usize) -> String {{
            String::new()
        }}
    }}
}}
"
    )
}

fn cargo_check_generated_ui(rust: &str, label: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let std_path = workspace_root().join("crates/w3cos-std");
    std::fs::write(
        dir.path().join("Cargo.toml"),
        format!(
            "[package]\nname = \"w3cos-generated-style-check\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nw3cos-std = {{ path = {:?} }}\n",
            std_path
        ),
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/main.rs"),
        stub_runtime_for_style_check(rust),
    )
    .unwrap();

    let mut cmd = Command::new("cargo");
    cmd.arg("check")
        .current_dir(dir.path())
        .env("CARGO_TARGET_DIR", workspace_root().join("target"));
    let output = cmd
        .output()
        .unwrap_or_else(|e| panic!("cargo check {label}: {e}"));
    assert!(
        output.status.success(),
        "{label} generated Rust failed to compile against the current Style API:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn hello_tsx_generated_rust_compiles_against_current_style_api() {
    let app = workspace_root().join("examples/hello-tsx/app.tsx");
    let source = std::fs::read_to_string(&app).unwrap();
    let rust = w3cos_compiler::compile_to_rust(&source).expect("compile hello-tsx");
    assert_ui_rust_output(&rust, &app);
    cargo_check_generated_ui(&rust, "examples/hello-tsx/app.tsx");
}

#[test]
fn css_and_scss_examples_emit_standalone_projects() {
    let root = workspace_root();
    for name in ["css-demo", "scss-demo"] {
        let path = root.join("examples").join(name).join("app.tsx");
        assert!(path.is_file(), "missing {name}");
        let out = tempfile::tempdir().expect("tempdir");
        w3cos_compiler::compile_from_file(&path, out.path())
            .unwrap_or_else(|e| panic!("compile_from_file {name}: {e}"));
        assert!(
            out.path().join("src/main.rs").is_file(),
            "{name} should emit src/main.rs"
        );
        let main_rs = std::fs::read_to_string(out.path().join("src/main.rs")).unwrap();
        assert!(main_rs.contains("build_ui"));
    }
}

#[test]
fn logidesk_native_app_compiles_when_present() {
    let app =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../apps/logidesk-native/app.tsx");
    if !app.is_file() {
        eprintln!(
            "skip logidesk_native_app_compiles_when_present: {}",
            app.display()
        );
        return;
    }
    let source = std::fs::read_to_string(&app).unwrap();
    let rust = w3cos_compiler::compile_to_rust(&source).unwrap();
    assert_ui_rust_output(&rust, &app);
    assert!(
        rust.contains("ensure_signals"),
        "reactive native app should register signals once"
    );
    assert!(
        rust.contains("button_with_click"),
        "native driver buttons should wire onClick"
    );
}
