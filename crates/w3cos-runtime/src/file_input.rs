//! `<input type="file">` activation through the desktop `host-file-picker`.
//!
//! Click and `showPicker()` reuse [`crate::file_picker_host`] and the same
//! headless injection as File System Access (`set_native_open_files`,
//! `set_native_directory`, `set_picker_aborted`, `set_picker_unavailable`).
//! A cancelled panel leaves `files` unchanged and is reported as
//! [`FileInputOutcome::Cancelled`]. A missing adapter, display, or portal is
//! [`FileInputOutcome::Unavailable`] and never invents a `FileList`.
//!
//! Headless CI does not open a real panel unless
//! `W3COS_FILE_PICKER_DEVICE_TESTS=1`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use w3cos_core::Value;

use crate::dialog::{FileFilter, OpenDialogOptions};
use crate::dom;
use crate::file_picker_host::{self, PickerError};
use crate::file_system_web;

thread_local! {
    static LAST_ACCEPT_FILTERS: RefCell<Vec<FileFilter>> = const { RefCell::new(Vec::new()) };
    static UNAVAILABLE_WARNED: Cell<bool> = const { Cell::new(false) };
}

/// Result of attempting to open a file or directory picker for an input.
pub enum FileInputOutcome {
    /// Real files chosen by the host or native panel.
    Selected(Vec<Value>),
    /// The user dismissed the picker; existing `files` must stay intact.
    Cancelled,
    /// No adapter, display, or portal; do not invent files.
    Unavailable,
    /// Not a file input, or activation should not open a picker.
    Ignored,
    /// iOS should present the UIKit document picker asynchronously.
    #[cfg(target_os = "ios")]
    RequestIos,
}

pub fn is_file_input(node: u32) -> bool {
    dom::tag_name(node) == "input"
        && dom::get_attribute(node, "type").is_some_and(|value| value.eq_ignore_ascii_case("file"))
}

pub fn last_accept_filters() -> Vec<FileFilter> {
    LAST_ACCEPT_FILTERS.with(|slot| slot.borrow().clone())
}

pub fn warn_unavailable() {
    if !UNAVAILABLE_WARNED.replace(true) {
        eprintln!(
            "[w3cos] warning: <input type=\"file\"> has no native file picker adapter in this \
             host; leaving files unchanged"
        );
    }
}

/// Parse the HTML `accept` attribute into native picker filters.
///
/// Malformed tokens are ignored. Valid tokens are extensions (`.pdf`),
/// MIME types (`image/png`, `text/plain`), and the HTML wildcards
/// `image/*`, `audio/*`, and `video/*`.
pub fn parse_accept_attribute(accept: &str) -> Vec<FileFilter> {
    let mut filters = Vec::new();
    for token in accept.split(',') {
        if let Some(filter) = accept_token_to_filter(token.trim()) {
            filters.push(filter);
        }
    }
    filters
}

fn accept_token_to_filter(token: &str) -> Option<FileFilter> {
    if token.is_empty() {
        return None;
    }
    if token.starts_with('.') {
        let extension = token.trim_start_matches('.');
        if extension.is_empty()
            || extension.contains(['/', '\\', '\0', '.', ',', ';'])
            || extension.contains("..")
        {
            return None;
        }
        return Some(FileFilter {
            name: extension.to_ascii_uppercase(),
            extensions: vec![extension.to_ascii_lowercase()],
        });
    }
    if !token.contains('/') || token.contains(';') {
        return None;
    }
    let (essence, rest) = token.split_once('/')?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    let mime = format!(
        "{}/{}",
        essence.trim().to_ascii_lowercase(),
        rest.trim().to_ascii_lowercase()
    );
    let extensions = extensions_for_accept_mime(&mime)?;
    Some(FileFilter {
        name: mime,
        extensions,
    })
}

fn extensions_for_accept_mime(mime: &str) -> Option<Vec<String>> {
    let extensions: &[&str] = match mime {
        "image/*" => &[
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff",
        ],
        "audio/*" => &["mp3", "wav", "ogg", "m4a", "aac", "flac", "oga"],
        "video/*" => &["mp4", "webm", "mkv", "mov", "avi", "ogv"],
        "image/png" => &["png"],
        "image/jpeg" => &["jpg", "jpeg"],
        "image/gif" => &["gif"],
        "image/webp" => &["webp"],
        "image/bmp" => &["bmp"],
        "image/svg+xml" => &["svg"],
        "image/x-icon" | "image/vnd.microsoft.icon" => &["ico"],
        "text/plain" => &["txt", "text"],
        "text/html" => &["html", "htm"],
        "text/css" => &["css"],
        "text/csv" => &["csv"],
        "text/javascript" | "application/javascript" => &["js", "mjs"],
        "application/json" => &["json"],
        "application/pdf" => &["pdf"],
        "application/xml" | "text/xml" => &["xml"],
        "application/zip" => &["zip"],
        "audio/mpeg" => &["mp3"],
        "audio/wav" | "audio/x-wav" => &["wav"],
        "audio/ogg" => &["ogg"],
        "video/mp4" => &["mp4"],
        "video/webm" => &["webm"],
        _ => return None,
    };
    Some(extensions.iter().map(|ext| (*ext).to_string()).collect())
}

pub fn mime_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "txt" | "text" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "xml" => "application/xml",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

fn last_modified_ms(path: &Path) -> f64 {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or(0.0)
}

pub fn file_from_path(path: &Path, relative: Option<&str>) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let options = Value::object(HashMap::from([
        ("type".to_string(), Value::string(mime_type_for_path(path))),
        (
            "lastModified".to_string(),
            Value::Number(last_modified_ms(path)),
        ),
    ]));
    let file = w3cos_core::class::construct(
        &crate::files::file_class(),
        vec![
            Value::array(vec![w3cos_core::binary::array_buffer_value(bytes)]),
            Value::string(&name),
            options,
        ],
    );
    if let Some(relative) = relative.filter(|value| !value.is_empty()) {
        file.set_property("webkitRelativePath", Value::string(relative));
    }
    Some(file)
}

fn collect_directory_files(root: &Path) -> Vec<(PathBuf, String)> {
    let dir_name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut files = Vec::new();
    walk_directory(root, &dir_name, &mut files);
    files.sort_by(|left, right| left.1.cmp(&right.1));
    files
}

fn walk_directory(dir: &Path, prefix: &str, files: &mut Vec<(PathBuf, String)>) {
    let mut entries = std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if path.is_dir() {
            walk_directory(&path, &relative, files);
        } else if path.is_file() {
            files.push((path, relative));
        }
    }
}

fn files_from_entries(entries: Vec<(PathBuf, String)>) -> Vec<Value> {
    entries
        .into_iter()
        .filter_map(|(path, relative)| file_from_path(&path, Some(&relative)))
        .collect()
}

fn files_from_open_paths(paths: Vec<PathBuf>, multiple: bool) -> Vec<Value> {
    let paths = if multiple {
        paths
    } else {
        paths.into_iter().take(1).collect()
    };
    paths
        .into_iter()
        .filter_map(|path| file_from_path(&path, None))
        .collect()
}

fn record_accept_filters(filters: Vec<FileFilter>) {
    LAST_ACCEPT_FILTERS.with(|slot| *slot.borrow_mut() = filters);
}

fn open_options(filters: Vec<FileFilter>) -> OpenDialogOptions {
    OpenDialogOptions {
        title: None,
        default_path: None,
        filters,
    }
}

fn map_picker_error(error: PickerError) -> FileInputOutcome {
    match error {
        PickerError::Aborted => FileInputOutcome::Cancelled,
        PickerError::Unsupported(_) => FileInputOutcome::Unavailable,
    }
}

/// Open a file or directory picker for `node` and return selected `File`s.
pub fn activate(node: u32) -> FileInputOutcome {
    if !is_file_input(node) {
        return FileInputOutcome::Ignored;
    }
    if dom::has_attribute(node, "disabled") {
        return FileInputOutcome::Ignored;
    }

    let multiple = dom::has_attribute(node, "multiple");
    let directory = dom::has_attribute(node, "webkitdirectory");
    let accept = dom::get_attribute(node, "accept").unwrap_or_default();
    let filters = parse_accept_attribute(&accept);
    record_accept_filters(filters.clone());

    if file_system_web::picker_aborted() {
        return FileInputOutcome::Cancelled;
    }
    if file_system_web::picker_unavailable() {
        return FileInputOutcome::Unavailable;
    }

    if directory {
        if let Some(root) = file_system_web::injected_directory() {
            if !root.is_dir() {
                return FileInputOutcome::Cancelled;
            }
            return FileInputOutcome::Selected(files_from_entries(collect_directory_files(&root)));
        }
        if let Some(paths) = file_system_web::injected_open_files() {
            let files = files_from_open_paths(paths, true);
            return if files.is_empty() {
                FileInputOutcome::Cancelled
            } else {
                FileInputOutcome::Selected(files)
            };
        }
        #[cfg(target_os = "ios")]
        {
            return FileInputOutcome::RequestIos;
        }
        match file_picker_host::pick_directory(open_options(Vec::new())) {
            Ok(root) if root.is_dir() => {
                FileInputOutcome::Selected(files_from_entries(collect_directory_files(&root)))
            }
            Ok(_) => FileInputOutcome::Cancelled,
            Err(error) => map_picker_error(error),
        }
    } else {
        if let Some(paths) = file_system_web::injected_open_files() {
            let files = files_from_open_paths(paths, multiple);
            return if files.is_empty() {
                FileInputOutcome::Cancelled
            } else {
                FileInputOutcome::Selected(files)
            };
        }
        if let Some(root) = file_system_web::injected_directory() {
            if root.is_dir() {
                let mut entries = collect_directory_files(&root);
                if !multiple {
                    entries.truncate(1);
                }
                let files = files_from_entries(entries);
                return if files.is_empty() {
                    FileInputOutcome::Cancelled
                } else {
                    FileInputOutcome::Selected(files)
                };
            }
        }
        #[cfg(target_os = "ios")]
        {
            return FileInputOutcome::RequestIos;
        }
        match file_picker_host::pick_open(open_options(filters), multiple) {
            Ok(paths) => {
                let files = files_from_open_paths(paths, multiple);
                if files.is_empty() {
                    FileInputOutcome::Cancelled
                } else {
                    FileInputOutcome::Selected(files)
                }
            }
            Err(error) => map_picker_error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsdom::{self, document_value};

    fn setup() {
        crate::dom::reset_document();
        jsdom::reset_bridge();
        file_system_web::set_native_open_files(None);
        file_system_web::set_native_directory(None);
        file_system_web::set_picker_aborted(false);
        file_system_web::set_picker_unavailable(false);
        LAST_ACCEPT_FILTERS.with(|slot| slot.borrow_mut().clear());
        UNAVAILABLE_WARNED.with(|warned| warned.set(false));
    }

    fn create_file_input() -> Value {
        let document = document_value();
        let input = document.call_method("createElement", vec![Value::string("input")]);
        input.set_property("type", Value::string("file"));
        document
            .get_property("body")
            .call_method("appendChild", vec![input.clone()]);
        input
    }

    fn temp_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "w3cos-file-input-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn listen(input: &Value, name: &str, log: &std::rc::Rc<std::cell::RefCell<String>>) {
        let log = std::rc::Rc::clone(log);
        let name = name.to_string();
        input.call_method(
            "addEventListener",
            vec![
                Value::string(&name),
                Value::function(move |_, _| {
                    log.borrow_mut().push_str(&name);
                    log.borrow_mut().push(',');
                    Value::Undefined
                }),
            ],
        );
    }

    fn seed_existing_file(input: &Value, root: &Path) {
        std::fs::write(root.join("keep.txt"), "keep").unwrap();
        file_system_web::set_native_open_files(Some(vec![root.join("keep.txt")]));
        input.call_method("click", vec![]);
        file_system_web::set_native_open_files(None);
        assert_eq!(
            input
                .get_property("files")
                .get_property("0")
                .get_property("name")
                .to_js_string(),
            "keep.txt"
        );
    }

    #[test]
    fn accept_parsing_forwards_mime_types_extensions_and_ignores_malformed_tokens() {
        let filters = parse_accept_attribute(
            "image/png, .pdf, text/plain, image/*, .json, not-a-type, ., image/png;charset=utf-8, application/*,",
        );
        assert!(
            filters.contains(&FileFilter {
                name: "image/png".into(),
                extensions: vec!["png".into()],
            }),
            "{filters:?}"
        );
        assert!(
            filters.contains(&FileFilter {
                name: "PDF".into(),
                extensions: vec!["pdf".into()],
            }),
            "{filters:?}"
        );
        assert!(
            filters.contains(&FileFilter {
                name: "text/plain".into(),
                extensions: vec!["txt".into(), "text".into()],
            }),
            "{filters:?}"
        );
        assert!(
            filters.contains(&FileFilter {
                name: "image/*".into(),
                extensions: vec![
                    "png".into(),
                    "jpg".into(),
                    "jpeg".into(),
                    "gif".into(),
                    "webp".into(),
                    "bmp".into(),
                    "svg".into(),
                    "ico".into(),
                    "tif".into(),
                    "tiff".into(),
                ],
            }),
            "{filters:?}"
        );
        assert!(
            filters.contains(&FileFilter {
                name: "JSON".into(),
                extensions: vec!["json".into()],
            }),
            "{filters:?}"
        );
        assert_eq!(filters.len(), 5, "{filters:?}");
    }

    #[test]
    fn injected_single_and_multiple_selection_delivers_real_files_and_events() {
        setup();
        let root = temp_root("select");
        std::fs::write(root.join("one.txt"), "hello-file").unwrap();
        std::fs::write(root.join("two.json"), "{\"ok\":true}").unwrap();
        file_system_web::set_native_open_files(Some(vec![
            root.join("one.txt"),
            root.join("two.json"),
        ]));

        let input = create_file_input();
        let log = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        listen(&input, "input", &log);
        listen(&input, "change", &log);
        listen(&input, "cancel", &log);
        input.call_method("click", vec![]);
        let files = input.get_property("files");
        assert_eq!(files.get_property("length").to_u32(), 1);
        assert_eq!(
            files.get_property("0").get_property("name").to_js_string(),
            "one.txt"
        );
        assert_eq!(
            files.get_property("0").get_property("size").to_number(),
            10.0
        );
        assert_eq!(
            files.get_property("0").get_property("type").to_js_string(),
            "text/plain"
        );
        assert!(
            files
                .get_property("0")
                .get_property("lastModified")
                .to_number()
                > 0.0
        );
        assert_eq!(
            files
                .get_property("0")
                .call_method("text", vec![])
                .to_js_string(),
            "hello-file"
        );
        assert!(w3cos_core::class::instance_of(
            &files.get_property("0"),
            &crate::files::file_class()
        ));
        assert_eq!(&*log.borrow(), "input,change,");

        input.set_property("multiple", Value::Bool(true));
        log.borrow_mut().clear();
        input.call_method("showPicker", vec![]);
        let files = input.get_property("files");
        assert_eq!(files.get_property("length").to_u32(), 2);
        assert_eq!(
            files.get_property("0").get_property("name").to_js_string(),
            "one.txt"
        );
        assert_eq!(
            files.get_property("1").get_property("name").to_js_string(),
            "two.json"
        );
        assert_eq!(
            files.get_property("1").get_property("type").to_js_string(),
            "application/json"
        );
        assert_eq!(
            files
                .get_property("1")
                .call_method("text", vec![])
                .to_js_string(),
            "{\"ok\":true}"
        );
        assert_eq!(&*log.borrow(), "input,change,");
        assert_eq!(
            last_accept_filters(),
            Vec::<FileFilter>::new(),
            "empty accept should not invent filters"
        );

        file_system_web::set_native_open_files(None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn accept_filters_are_recorded_when_the_picker_runs() {
        setup();
        let root = temp_root("accept");
        std::fs::write(root.join("photo.png"), [1, 2, 3]).unwrap();
        file_system_web::set_native_open_files(Some(vec![root.join("photo.png")]));
        let input = create_file_input();
        input.set_property("accept", Value::string("image/png,.json,not-a-type"));
        input.call_method("click", vec![]);
        let filters = last_accept_filters();
        assert!(
            filters.iter().any(|filter| filter.extensions == ["png"]),
            "{filters:?}"
        );
        assert!(
            filters.iter().any(|filter| filter.extensions == ["json"]),
            "{filters:?}"
        );
        assert_eq!(
            input
                .get_property("files")
                .get_property("0")
                .get_property("type")
                .to_js_string(),
            "image/png"
        );
        file_system_web::set_native_open_files(None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn webkitdirectory_populates_relative_paths() {
        setup();
        let root = temp_root("photos");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        std::fs::write(root.join("sub").join("b.txt"), "bb").unwrap();
        file_system_web::set_native_directory(Some(root.clone()));
        let input = create_file_input();
        input.set_property("webkitdirectory", Value::Bool(true));
        let log = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        listen(&input, "input", &log);
        listen(&input, "change", &log);
        input.call_method("showPicker", vec![]);
        let files = input.get_property("files");
        assert_eq!(files.get_property("length").to_u32(), 2);
        let dir_name = root.file_name().unwrap().to_string_lossy();
        let first = files.get_property("0");
        let second = files.get_property("1");
        assert_eq!(first.get_property("name").to_js_string(), "a.txt");
        assert_eq!(
            first.get_property("webkitRelativePath").to_js_string(),
            format!("{dir_name}/a.txt")
        );
        assert_eq!(second.get_property("name").to_js_string(), "b.txt");
        assert_eq!(
            second.get_property("webkitRelativePath").to_js_string(),
            format!("{dir_name}/sub/b.txt")
        );
        assert_eq!(second.call_method("text", vec![]).to_js_string(), "bb");
        assert_eq!(&*log.borrow(), "input,change,");
        file_system_web::set_native_directory(None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_leaves_existing_files_intact_and_fires_cancel() {
        setup();
        let root = temp_root("cancel");
        let input = create_file_input();
        seed_existing_file(&input, &root);
        file_system_web::set_picker_aborted(true);
        let log = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        listen(&input, "input", &log);
        listen(&input, "change", &log);
        listen(&input, "cancel", &log);
        input.call_method("click", vec![]);
        let files = input.get_property("files");
        assert_eq!(files.get_property("length").to_u32(), 1);
        assert_eq!(
            files.get_property("0").get_property("name").to_js_string(),
            "keep.txt"
        );
        assert_eq!(&*log.borrow(), "cancel,");
        file_system_web::set_picker_aborted(false);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_adapter_and_disabled_do_not_fabricate_files() {
        setup();
        let root = temp_root("disabled");
        let input = create_file_input();
        seed_existing_file(&input, &root);
        file_system_web::set_picker_unavailable(true);
        let log = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        listen(&input, "input", &log);
        listen(&input, "change", &log);
        listen(&input, "cancel", &log);
        input.call_method("click", vec![]);
        let files = input.get_property("files");
        assert_eq!(files.get_property("length").to_u32(), 1);
        assert_eq!(
            files.get_property("0").get_property("name").to_js_string(),
            "keep.txt"
        );
        assert_eq!(&*log.borrow(), "");

        input.set_property("disabled", Value::Bool(true));
        file_system_web::set_picker_unavailable(false);
        std::fs::write(root.join("ignored.txt"), "nope").unwrap();
        file_system_web::set_native_open_files(Some(vec![root.join("ignored.txt")]));
        input.call_method("click", vec![]);
        assert_eq!(
            input
                .get_property("files")
                .get_property("0")
                .get_property("name")
                .to_js_string(),
            "keep.txt"
        );
        let thrown = w3cos_core::catch_js(|| input.call_method("showPicker", vec![])).unwrap_err();
        assert_eq!(
            thrown.get_property("name").to_js_string(),
            "InvalidStateError"
        );
        assert_eq!(
            input
                .get_property("files")
                .get_property("0")
                .get_property("name")
                .to_js_string(),
            "keep.txt"
        );
        file_system_web::set_native_open_files(None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
