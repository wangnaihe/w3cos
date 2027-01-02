//! Origin-private File System Access compatibility backed by a sandboxed temp root.
//!
//! `showOpenFilePicker` / `showSaveFilePicker` / `showDirectoryPicker` use a
//! host directory grant ([`set_native_directory`] and the other overrides)
//! when tests or a headless host inject one. Desktop builds with
//! `host-file-picker` otherwise open a real OS panel through
//! [`crate::file_picker_host`]. A cancelled panel is `AbortError`. A missing
//! adapter, display, or portal is `NotSupportedError`. Neither path invents
//! a file or a grant.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use w3cos_core::Value;

use crate::jsdom::{
    WeakRealmObject, disconnect_realm_class, realm_function, register_weak_realm_object,
    upgrade_realm_object,
};

thread_local! {
    static CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
    static VALUES: RefCell<Vec<WeakRealmObject>> = const { RefCell::new(Vec::new()) };
    static WARNING_EMITTED: Cell<bool> = const { Cell::new(false) };
    static NATIVE_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static NATIVE_QUOTA: Cell<Option<u64>> = const { Cell::new(None) };
    static NATIVE_OPEN_FILES: RefCell<Option<Vec<PathBuf>>> = const { RefCell::new(None) };
    static NATIVE_SAVE_PATH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static PICKER_ABORTED: Cell<bool> = const { Cell::new(false) };
    static PICKER_UNAVAILABLE: Cell<bool> = const { Cell::new(false) };
    static LAST_PICKER_DIR: RefCell<HashMap<String, PathBuf>> = RefCell::new(HashMap::new());
    static OPFS_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

const CLASS_NAMES: &[&str] = &[
    "FileSystemHandle",
    "FileSystemFileHandle",
    "FileSystemDirectoryHandle",
    "FileSystemObserver",
    "FileSystemWritableFileStream",
];

fn realm_file_system_function(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Value {
    realm_function(crate::jsdom::realm_generation(), f)
}

fn register_file_system_value(value: &Value) {
    register_weak_realm_object(&VALUES, value);
}

fn warning() {
    WARNING_EMITTED.with(|warned| {
        if !warned.replace(true) {
            eprintln!(
                "[w3cos] warning: File System Access OPFS uses a runtime-local directory; origin \
                 quotas and cross-process observation require a host adapter"
            );
        }
    });
}

fn error(name: &str, message: &str) -> Value {
    w3cos_core::web::dom_exception_instance(message, name)
}

fn rejected(name: &str, message: &str) -> Value {
    w3cos_core::promise::reject(vec![error(name, message)])
}

fn illegal(name: &'static str) -> Value {
    w3cos_core::throw_value(w3cos_core::error_instance(
        "TypeError",
        vec![Value::string(&format!("Illegal constructor: {name}"))],
    ))
}

fn build_class(name: &'static str) -> Value {
    let class = if name == "FileSystemObserver" {
        realm_file_system_function(|_, args| {
            observer_value(args.first().cloned().unwrap_or(Value::Undefined))
        })
    } else {
        realm_file_system_function(move |_, _| illegal(name))
    };
    class.set_property("name", Value::string(name));
    let prototype = Value::object(HashMap::new());
    prototype.set_property("constructor", class.clone());
    for member in class_members(name) {
        prototype.set_property(member, Value::Undefined);
    }
    let parent = match name {
        "FileSystemFileHandle" | "FileSystemDirectoryHandle" => {
            Some(class_for("FileSystemHandle").get_property("prototype"))
        }
        "FileSystemWritableFileStream" => {
            Some(crate::streams_web::writable_stream_class().get_property("prototype"))
        }
        _ => None,
    };
    if let Some(parent) = parent {
        w3cos_core::class::set_prototype_of(&prototype, &parent);
    }
    class.set_property("prototype", prototype);
    class
}

fn class_members(name: &str) -> &'static [&'static str] {
    match name {
        "FileSystemHandle" => &[
            "isSameEntry",
            "kind",
            "name",
            "queryPermission",
            "remove",
            "requestPermission",
        ],
        "FileSystemFileHandle" => &["createWritable", "getFile", "move"],
        "FileSystemDirectoryHandle" => &[
            "entries",
            "getDirectoryHandle",
            "getFileHandle",
            "keys",
            "removeEntry",
            "resolve",
            "values",
        ],
        "FileSystemObserver" => &["disconnect", "observe"],
        "FileSystemWritableFileStream" => &["mode", "seek", "truncate", "write"],
        _ => &[],
    }
}

pub fn class_for(name: &'static str) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let class = build_class(name);
        classes.borrow_mut().insert(name.to_string(), class.clone());
        class
    })
}

pub(crate) fn opfs_root_path() -> PathBuf {
    OPFS_ROOT.with(|slot| {
        slot.borrow()
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("w3cos-opfs"))
    })
}

/// Point this thread's OPFS root at `path`. `None` restores the temp default.
pub(crate) fn set_opfs_root(path: Option<PathBuf>) {
    OPFS_ROOT.with(|slot| *slot.borrow_mut() = path);
}

fn valid_child_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

fn value_path(value: &Value) -> Option<PathBuf> {
    let path = value.get_property("__w3cos_path").to_js_string();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn permission_mode(mode: &str) -> &'static str {
    if mode == "read" { "read" } else { "readwrite" }
}

fn requested_permission_mode(options: Option<&Value>) -> Result<&'static str, Value> {
    let mode = options
        .filter(|options| !options.is_undefined() && !options.is_null())
        .map(|options| options.get_property("mode"))
        .filter(|mode| !mode.is_undefined() && !mode.is_null())
        .map(|mode| mode.to_js_string())
        .filter(|mode| !mode.is_empty());
    match mode.as_deref() {
        None | Some("read") => Ok("read"),
        Some("readwrite") => Ok("readwrite"),
        Some(_) => Err(w3cos_core::error_instance(
            "TypeError",
            vec![Value::string(
                "FileSystemHandle permission mode must be \"read\" or \"readwrite\"",
            )],
        )),
    }
}

fn permission_state(granted: &str, requested: &str) -> &'static str {
    if requested == "readwrite" && granted != "readwrite" {
        "denied"
    } else {
        "granted"
    }
}

fn allows_write(mode: &str) -> bool {
    permission_mode(mode) == "readwrite"
}

fn write_not_allowed() -> Value {
    rejected(
        "NotAllowedError",
        "the file system handle was not granted readwrite permission",
    )
}

fn base_handle(path: &Path, kind: &str, mode: &str) -> Value {
    let granted = permission_mode(mode).to_string();
    let query_granted = granted.clone();
    let request_granted = granted.clone();
    let value = Value::object(HashMap::from([
        (
            "__w3cos_path".into(),
            Value::string(&path.to_string_lossy()),
        ),
        ("__w3cos_mode".into(), Value::string(&granted)),
        ("kind".into(), Value::string(kind)),
        (
            "name".into(),
            Value::string(
                &path
                    .file_name()
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_default(),
            ),
        ),
        (
            "queryPermission".into(),
            realm_file_system_function(move |_, args| {
                match requested_permission_mode(args.first()) {
                    Ok(requested) => w3cos_core::promise::resolve(vec![Value::string(
                        permission_state(&query_granted, requested),
                    )]),
                    Err(error) => w3cos_core::throw_value(error),
                }
            }),
        ),
        (
            "requestPermission".into(),
            realm_file_system_function(move |_, args| {
                match requested_permission_mode(args.first()) {
                    Ok(requested) => w3cos_core::promise::resolve(vec![Value::string(
                        permission_state(&request_granted, requested),
                    )]),
                    Err(error) => w3cos_core::throw_value(error),
                }
            }),
        ),
    ]));
    let own_path = path.to_path_buf();
    value.set_property(
        "isSameEntry",
        realm_file_system_function(move |_, args| {
            let same = args
                .first()
                .and_then(value_path)
                .is_some_and(|other| other == own_path);
            w3cos_core::promise::resolve(vec![Value::Bool(same)])
        }),
    );
    let remove_path = path.to_path_buf();
    let remove_mode = granted.clone();
    value.set_property(
        "remove",
        realm_file_system_function(move |_, options| {
            if !allows_write(&remove_mode) {
                return write_not_allowed();
            }
            let recursive = options
                .first()
                .is_some_and(|value| value.get_property("recursive").to_bool());
            let result = if remove_path.is_dir() {
                if recursive {
                    std::fs::remove_dir_all(&remove_path)
                } else {
                    std::fs::remove_dir(&remove_path)
                }
            } else {
                std::fs::remove_file(&remove_path)
            };
            match result {
                Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
                Err(err) => rejected("NotAllowedError", &err.to_string()),
            }
        }),
    );
    register_file_system_value(&value);
    value
}

fn bytes_of(value: &Value) -> Vec<u8> {
    crate::files::blob_bytes(value)
        .or_else(|| w3cos_core::binary::bytes_of(value))
        .unwrap_or_else(|| value.to_js_string().into_bytes())
}

fn file_value(path: PathBuf) -> Value {
    file_handle(path, "readwrite")
}

fn file_handle(path: PathBuf, mode: &str) -> Value {
    let value = base_handle(&path, "file", mode);
    let get_path = path.clone();
    value.set_property(
        "getFile",
        realm_file_system_function(move |_, _| match std::fs::read(&get_path) {
            Ok(bytes) => {
                let data = w3cos_core::binary::typed_array_value(
                    bytes
                        .into_iter()
                        .map(|byte| Value::Number(byte as f64))
                        .collect(),
                );
                let file = w3cos_core::class::construct(
                    &crate::files::file_class(),
                    vec![
                        Value::array(vec![data]),
                        Value::string(
                            &get_path
                                .file_name()
                                .map(|name| name.to_string_lossy())
                                .unwrap_or_default(),
                        ),
                    ],
                );
                w3cos_core::promise::resolve(vec![file])
            }
            Err(err) => rejected("NotReadableError", &err.to_string()),
        }),
    );
    let writable_path = path.clone();
    let writable_mode = permission_mode(mode).to_string();
    value.set_property(
        "createWritable",
        realm_file_system_function(move |_, options| {
            if !allows_write(&writable_mode) {
                return write_not_allowed();
            }
            let keep = options
                .first()
                .is_some_and(|options| options.get_property("keepExistingData").to_bool());
            w3cos_core::promise::resolve(vec![writable_value(writable_path.clone(), keep)])
        }),
    );
    let move_path = path.clone();
    let move_mode = permission_mode(mode).to_string();
    value.set_property(
        "move",
        realm_file_system_function(move |_, args| {
            if !allows_write(&move_mode) {
                return write_not_allowed();
            }
            let Some(name) = args.last().map(Value::to_js_string) else {
                return rejected("TypeError", "A destination name is required");
            };
            if !valid_child_name(&name) {
                return rejected("TypeMismatchError", "Invalid file name");
            }
            let destination = move_path.with_file_name(name);
            match std::fs::rename(&move_path, &destination) {
                Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
                Err(err) => rejected("NotAllowedError", &err.to_string()),
            }
        }),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &class_for("FileSystemFileHandle").get_property("prototype"),
    );
    value
}

fn writable_value(path: PathBuf, keep_existing: bool) -> Value {
    let initial = if keep_existing {
        std::fs::read(&path).unwrap_or_default()
    } else {
        Vec::new()
    };
    let bytes = Rc::new(RefCell::new(initial));
    let position = Rc::new(Cell::new(0usize));
    let value = Value::object(HashMap::from([("mode".into(), Value::string("siloed"))]));
    let write_bytes = Rc::clone(&bytes);
    let write_position = Rc::clone(&position);
    let write_path = path.clone();
    value.set_property(
        "write",
        realm_file_system_function(move |_, args| {
            let input = args.first().cloned().unwrap_or(Value::Undefined);
            let kind = input.get_property("type").to_js_string();
            if kind == "seek" {
                write_position.set(input.get_property("position").to_u32() as usize);
            } else if kind == "truncate" {
                write_bytes
                    .borrow_mut()
                    .resize(input.get_property("size").to_u32() as usize, 0);
            } else {
                let data = if kind == "write" {
                    if !input.get_property("position").is_undefined() {
                        write_position.set(input.get_property("position").to_u32() as usize);
                    }
                    bytes_of(&input.get_property("data"))
                } else {
                    bytes_of(&input)
                };
                let start = write_position.get();
                let mut target = write_bytes.borrow_mut();
                if target.len() < start + data.len() {
                    target.resize(start + data.len(), 0);
                }
                target[start..start + data.len()].copy_from_slice(&data);
                write_position.set(start + data.len());
            }
            if let Some(parent) = write_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Some(quota_error) = quota_exceeded(&write_path, write_bytes.borrow().len()) {
                return w3cos_core::promise::reject(vec![quota_error]);
            }
            match std::fs::write(&write_path, &*write_bytes.borrow()) {
                Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
                Err(err) => rejected("NotAllowedError", &err.to_string()),
            }
        }),
    );
    for (method, truncate) in [("seek", false), ("truncate", true)] {
        let position = Rc::clone(&position);
        let bytes = Rc::clone(&bytes);
        let path = path.clone();
        value.set_property(
            method,
            realm_file_system_function(move |_, args| {
                let amount = args.first().map(Value::to_u32).unwrap_or_default() as usize;
                if truncate {
                    bytes.borrow_mut().resize(amount, 0);
                    if let Err(err) = std::fs::write(&path, &*bytes.borrow()) {
                        return rejected("NotAllowedError", &err.to_string());
                    }
                } else {
                    position.set(amount);
                }
                w3cos_core::promise::resolve(vec![Value::Undefined])
            }),
        );
    }
    value.set_property(
        "close",
        realm_file_system_function(|_, _| w3cos_core::promise::resolve(vec![Value::Undefined])),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &class_for("FileSystemWritableFileStream").get_property("prototype"),
    );
    register_file_system_value(&value);
    value
}

fn async_iterator(values: Vec<Value>) -> Value {
    let values = Rc::new(values);
    let index = Rc::new(Cell::new(0usize));
    let iterator = Value::object(HashMap::new());
    let next_values = Rc::clone(&values);
    let next_index = Rc::clone(&index);
    iterator.set_property(
        "next",
        realm_file_system_function(move |_, _| {
            let index = next_index.get();
            next_index.set(index + 1);
            w3cos_core::promise::resolve(vec![Value::object(HashMap::from([
                (
                    "value".into(),
                    next_values.get(index).cloned().unwrap_or(Value::Undefined),
                ),
                ("done".into(), Value::Bool(index >= next_values.len())),
            ]))])
        }),
    );
    let iterator_self = iterator.clone();
    let async_iterator = realm_file_system_function(move |_, _| iterator_self.clone());
    iterator.set_property("__w3cos_symbol_async_iterator", async_iterator.clone());
    iterator.set_property("__w3cos_symbol_asyncIterator", async_iterator);
    register_file_system_value(&iterator);
    iterator
}

fn directory_entries(path: &Path, listing: &str, permission: &str) -> Value {
    let Ok(entries) = std::fs::read_dir(path) else {
        return async_iterator(Vec::new());
    };
    let values = entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            let handle = if path.is_dir() {
                directory_handle(path, permission)
            } else {
                file_handle(path, permission)
            };
            match listing {
                "keys" => handle.get_property("name"),
                "values" => handle,
                _ => Value::array(vec![handle.get_property("name"), handle]),
            }
        })
        .collect();
    async_iterator(values)
}

fn directory_value(path: PathBuf) -> Value {
    directory_handle(path, "readwrite")
}

fn directory_handle(path: PathBuf, mode: &str) -> Value {
    let permission = permission_mode(mode).to_string();
    let value = base_handle(&path, "directory", &permission);
    for (method, directory) in [("getFileHandle", false), ("getDirectoryHandle", true)] {
        let parent = path.clone();
        let child_mode = permission.clone();
        value.set_property(
            method,
            realm_file_system_function(move |_, args| {
                let name = args.first().map(Value::to_js_string).unwrap_or_default();
                if !valid_child_name(&name) {
                    return rejected("TypeMismatchError", "Invalid child name");
                }
                let target = parent.join(name);
                let create = args
                    .get(1)
                    .is_some_and(|options| options.get_property("create").to_bool());
                if create {
                    if !allows_write(&child_mode) {
                        return write_not_allowed();
                    }
                    let result = if directory {
                        std::fs::create_dir_all(&target)
                    } else {
                        std::fs::OpenOptions::new()
                            .create(true)
                            .write(true)
                            .truncate(false)
                            .open(&target)
                            .map(|_| ())
                    };
                    if let Err(err) = result {
                        return rejected("NotAllowedError", &err.to_string());
                    }
                } else if !target.exists() {
                    return rejected("NotFoundError", "The requested entry does not exist");
                }
                w3cos_core::promise::resolve(vec![if directory {
                    directory_handle(target, &child_mode)
                } else {
                    file_handle(target, &child_mode)
                }])
            }),
        );
    }
    for (method, listing) in [
        ("entries", "entries"),
        ("keys", "keys"),
        ("values", "values"),
    ] {
        let directory = path.clone();
        let child_mode = permission.clone();
        value.set_property(
            method,
            realm_file_system_function(move |_, _| {
                directory_entries(&directory, listing, &child_mode)
            }),
        );
    }
    let remove_parent = path.clone();
    let remove_mode = permission.clone();
    value.set_property(
        "removeEntry",
        realm_file_system_function(move |_, args| {
            if !allows_write(&remove_mode) {
                return write_not_allowed();
            }
            let name = args.first().map(Value::to_js_string).unwrap_or_default();
            if !valid_child_name(&name) {
                return rejected("TypeMismatchError", "Invalid child name");
            }
            let target = remove_parent.join(name);
            let recursive = args
                .get(1)
                .is_some_and(|options| options.get_property("recursive").to_bool());
            let result = if target.is_dir() {
                if recursive {
                    std::fs::remove_dir_all(target)
                } else {
                    std::fs::remove_dir(target)
                }
            } else {
                std::fs::remove_file(target)
            };
            match result {
                Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
                Err(err) => rejected("NotAllowedError", &err.to_string()),
            }
        }),
    );
    let resolve_parent = path.clone();
    value.set_property(
        "resolve",
        realm_file_system_function(move |_, args| {
            let result = args
                .first()
                .and_then(value_path)
                .and_then(|child| {
                    child
                        .strip_prefix(&resolve_parent)
                        .ok()
                        .map(Path::to_path_buf)
                })
                .map(|relative| {
                    Value::array(
                        relative
                            .components()
                            .map(|part| Value::string(&part.as_os_str().to_string_lossy()))
                            .collect(),
                    )
                })
                .unwrap_or(Value::Null);
            w3cos_core::promise::resolve(vec![result])
        }),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &class_for("FileSystemDirectoryHandle").get_property("prototype"),
    );
    value
}

fn observer_value(callback: Value) -> Value {
    if !callback.is_function() {
        w3cos_core::throw_value(w3cos_core::error_instance(
            "TypeError",
            vec![Value::string("FileSystemObserver requires a callback")],
        ));
    }
    let observer = Value::object(HashMap::new());
    observer.set_property(
        "observe",
        realm_file_system_function(move |_, _| {
            warning();
            w3cos_core::promise::resolve(vec![Value::Undefined])
        }),
    );
    observer.set_property(
        "disconnect",
        realm_file_system_function(|_, _| Value::Undefined),
    );
    w3cos_core::class::set_prototype_of(
        &observer,
        &class_for("FileSystemObserver").get_property("prototype"),
    );
    register_file_system_value(&observer);
    observer
}

fn quota_exceeded(path: &Path, len: usize) -> Option<Value> {
    if let (Some(quota), Some(root)) = (
        NATIVE_QUOTA.with(Cell::get),
        NATIVE_ROOT.with(|slot| slot.borrow().clone()),
    ) {
        if path.starts_with(&root) && len as u64 > quota {
            return Some(error(
                "QuotaExceededError",
                "the write exceeds the granted native file-system quota",
            ));
        }
    }
    match crate::storage_buckets::check_write(path, len as u64) {
        Ok(()) => None,
        Err(error) => Some(self::error(error.name(), error.message())),
    }
}

pub fn set_native_directory(path: Option<PathBuf>) {
    NATIVE_ROOT.with(|slot| *slot.borrow_mut() = path);
}

pub fn set_native_quota(bytes: Option<u64>) {
    NATIVE_QUOTA.with(|quota| quota.set(bytes));
}

/// Inject the files `showOpenFilePicker` should return without opening a panel.
pub fn set_native_open_files(paths: Option<Vec<PathBuf>>) {
    NATIVE_OPEN_FILES.with(|slot| *slot.borrow_mut() = paths);
}

/// Inject the path `showSaveFilePicker` should return without opening a panel.
pub fn set_native_save_path(path: Option<PathBuf>) {
    NATIVE_SAVE_PATH.with(|slot| *slot.borrow_mut() = path);
}

/// Force the next picker call to reject `AbortError` (user cancellation).
pub fn set_picker_aborted(aborted: bool) {
    PICKER_ABORTED.with(|slot| slot.set(aborted));
}

/// Force the next picker call to reject `NotSupportedError` (no display/portal).
pub fn set_picker_unavailable(unavailable: bool) {
    PICKER_UNAVAILABLE.with(|slot| slot.set(unavailable));
}

pub(crate) fn injected_open_files() -> Option<Vec<PathBuf>> {
    NATIVE_OPEN_FILES.with(|slot| slot.borrow().clone())
}

pub(crate) fn injected_directory() -> Option<PathBuf> {
    NATIVE_ROOT.with(|slot| slot.borrow().clone())
}

pub(crate) fn picker_aborted() -> bool {
    PICKER_ABORTED.with(Cell::get)
}

pub(crate) fn picker_unavailable() -> bool {
    PICKER_UNAVAILABLE.with(Cell::get)
}

fn require_file_system() -> Result<(), Value> {
    crate::capability_gate::require("file-system")
        .map_err(|error| w3cos_core::promise::reject(vec![error]))
}

fn picker_host_override() -> Result<(), Value> {
    if PICKER_ABORTED.with(Cell::get) {
        return Err(rejected(
            "AbortError",
            "the file picker was dismissed; no directory was chosen",
        ));
    }
    if PICKER_UNAVAILABLE.with(Cell::get) {
        return Err(rejected(
            "NotSupportedError",
            "no display or XDG Desktop Portal is available for the file picker",
        ));
    }
    Ok(())
}

fn native_root() -> Option<PathBuf> {
    NATIVE_ROOT.with(|slot| slot.borrow().clone())
}

fn well_known_directory(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    let folder = match name {
        "desktop" => "Desktop",
        "documents" => "Documents",
        "downloads" => "Downloads",
        "music" => "Music",
        "pictures" => "Pictures",
        "videos" => "Videos",
        _ => return None,
    };
    Some(home.join(folder))
}

fn resolve_start_in(options: &Value) -> Option<PathBuf> {
    let start = options.get_property("startIn");
    if start.is_undefined() || start.is_null() {
        return None;
    }
    if let Some(path) = value_path(&start) {
        return Some(if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path.as_path()).to_path_buf()
        });
    }
    well_known_directory(&start.to_js_string())
}

fn picker_id(options: &Value) -> String {
    options.get_property("id").to_js_string()
}

fn remember_picker_id(id: &str, path: &Path) {
    if id.is_empty() {
        return;
    }
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    };
    LAST_PICKER_DIR.with(|slot| {
        slot.borrow_mut().insert(id.to_string(), dir);
    });
}

fn start_directory(options: &Value) -> Option<PathBuf> {
    if let Some(path) = resolve_start_in(options) {
        return Some(path);
    }
    let id = picker_id(options);
    if id.is_empty() {
        return None;
    }
    LAST_PICKER_DIR.with(|slot| slot.borrow().get(&id).cloned())
}

fn granted_search_root(options: &Value) -> Option<PathBuf> {
    let root = native_root()?;
    if let Some(start) = start_directory(options)
        && start.starts_with(&root)
    {
        return Some(start);
    }
    Some(root)
}

struct AcceptFilter {
    native: Vec<crate::dialog::FileFilter>,
    allowed_extensions: Option<HashSet<String>>,
}

fn normalize_extension(value: &str) -> Option<String> {
    let extension = value.trim();
    if !extension.starts_with('.')
        || extension.len() < 2
        || extension.contains(['/', '\\', '\0'])
        || extension.contains("..")
    {
        return None;
    }
    Some(extension.trim_start_matches('.').to_ascii_lowercase())
}

fn extensions_from_accept_value(value: &Value) -> Result<Vec<String>, Value> {
    if value.is_undefined() || value.is_null() {
        return Ok(Vec::new());
    }
    if value.is_array() {
        let length = value.get_property("length").to_u32();
        let mut extensions = Vec::new();
        for index in 0..length {
            let item = value.get_property(&index.to_string());
            let Some(extension) = normalize_extension(&item.to_js_string()) else {
                return Err(type_error(
                    "File picker accept types must use extensions that start with \".\"",
                ));
            };
            extensions.push(extension);
        }
        return Ok(extensions);
    }
    let Some(extension) = normalize_extension(&value.to_js_string()) else {
        return Err(type_error(
            "File picker accept types must use extensions that start with \".\"",
        ));
    };
    Ok(vec![extension])
}

fn parse_accept_filters(options: &Value) -> Result<AcceptFilter, Value> {
    let exclude_all = options.get_property("excludeAcceptAllOption").to_bool();
    let types = options.get_property("types");
    let length = if types.is_undefined() || types.is_null() {
        0
    } else {
        types.get_property("length").to_u32()
    };
    if exclude_all && length == 0 {
        return Err(type_error(
            "excludeAcceptAllOption requires at least one file type",
        ));
    }
    let mut native = Vec::new();
    let mut allowed = HashSet::new();
    for index in 0..length {
        let entry = types.get_property(&index.to_string());
        let description = entry.get_property("description").to_js_string();
        let accept = entry.get_property("accept");
        let mut extensions = Vec::new();
        let mime_keys = accept
            .as_object()
            .map(|object| object.borrow().keys())
            .unwrap_or_default();
        for mime in mime_keys {
            extensions.extend(extensions_from_accept_value(&accept.get_property(&mime))?);
        }
        if extensions.is_empty() {
            return Err(type_error(
                "File picker accept types must include at least one extension",
            ));
        }
        allowed.extend(extensions.iter().cloned());
        let name = if description.is_empty() {
            "Files".to_string()
        } else {
            description
        };
        native.push(crate::dialog::FileFilter { name, extensions });
    }
    if !exclude_all {
        native.push(crate::dialog::FileFilter::new("All files", &["*"]));
    }
    Ok(AcceptFilter {
        native,
        allowed_extensions: exclude_all.then_some(allowed),
    })
}

fn file_matches_filter(path: &Path, filter: &AcceptFilter) -> bool {
    let Some(allowed) = &filter.allowed_extensions else {
        return true;
    };
    path.extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|extension| allowed.contains(&extension))
}

fn collect_granted_files(root: &Path, multiple: bool, filter: &AcceptFilter) -> Vec<PathBuf> {
    let mut files = std::fs::read_dir(root)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && file_matches_filter(path, filter))
        .collect::<Vec<_>>();
    files.sort();
    if multiple {
        files
    } else {
        files.into_iter().take(1).collect()
    }
}

fn map_picker_error(error: crate::file_picker_host::PickerError) -> Value {
    match error {
        crate::file_picker_host::PickerError::Aborted => rejected(
            "AbortError",
            "the file picker was dismissed; no directory was chosen",
        ),
        crate::file_picker_host::PickerError::Unsupported(message) => {
            rejected("NotSupportedError", message)
        }
    }
}

fn type_error(message: &str) -> Value {
    w3cos_core::error_instance("TypeError", vec![Value::string(message)])
}

fn throw_or_reject_type_error(error: Value) -> Value {
    w3cos_core::throw_value(error)
}

fn open_dialog_options(
    options: &Value,
    filters: Vec<crate::dialog::FileFilter>,
) -> crate::dialog::OpenDialogOptions {
    crate::dialog::OpenDialogOptions {
        title: None,
        default_path: start_directory(options),
        filters,
    }
}

fn save_dialog_options(
    options: &Value,
    suggested: &str,
    filters: Vec<crate::dialog::FileFilter>,
) -> crate::dialog::SaveDialogOptions {
    crate::dialog::SaveDialogOptions {
        title: None,
        default_path: start_directory(options),
        default_file_name: (!suggested.is_empty()).then(|| suggested.to_string()),
        filters,
    }
}

fn create_empty_file(path: &Path) -> Result<(), Value> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map(|_| ())
        .map_err(|err| rejected("NotAllowedError", &err.to_string()))
}

pub fn show_directory_picker(options: Value) -> Value {
    if let Err(rejected) = require_file_system() {
        return rejected;
    }
    if let Err(rejected) = picker_host_override() {
        return rejected;
    }
    let mode = match requested_permission_mode(Some(&options)) {
        Ok(mode) => mode,
        Err(error) => return throw_or_reject_type_error(error),
    };
    let id = picker_id(&options);
    if let Some(path) = granted_search_root(&options).or_else(native_root) {
        if !path.is_dir() {
            return rejected(
                "NotFoundError",
                &format!("{} is not a directory", path.display()),
            );
        }
        remember_picker_id(&id, &path);
        return w3cos_core::promise::resolve(vec![directory_handle(path, mode)]);
    }
    match crate::file_picker_host::pick_directory(open_dialog_options(&options, Vec::new())) {
        Ok(path) if path.is_dir() => {
            remember_picker_id(&id, &path);
            w3cos_core::promise::resolve(vec![directory_handle(path, mode)])
        }
        Ok(path) => rejected(
            "NotFoundError",
            &format!("{} is not a directory", path.display()),
        ),
        Err(error) => map_picker_error(error),
    }
}

pub fn show_open_file_picker(options: Value) -> Value {
    if let Err(rejected) = require_file_system() {
        return rejected;
    }
    if let Err(rejected) = picker_host_override() {
        return rejected;
    }
    let filter = match parse_accept_filters(&options) {
        Ok(filter) => filter,
        Err(error) => return throw_or_reject_type_error(error),
    };
    let multiple = options.get_property("multiple").to_bool();
    let id = picker_id(&options);
    if let Some(files) = NATIVE_OPEN_FILES.with(|slot| slot.borrow().clone()) {
        let files: Vec<PathBuf> = files
            .into_iter()
            .filter(|path| path.is_file() && file_matches_filter(path, &filter))
            .collect();
        if files.is_empty() {
            return rejected(
                "AbortError",
                "the file picker found no files in the chosen directory",
            );
        }
        let files = if multiple {
            files
        } else {
            files.into_iter().take(1).collect()
        };
        if let Some(first) = files.first() {
            remember_picker_id(&id, first);
        }
        return w3cos_core::promise::resolve(vec![Value::array(
            files
                .into_iter()
                .map(|path| file_handle(path, "read"))
                .collect(),
        )]);
    }
    if let Some(root) = granted_search_root(&options) {
        let files = collect_granted_files(&root, multiple, &filter);
        if files.is_empty() {
            return rejected(
                "AbortError",
                "the file picker found no files in the chosen directory",
            );
        }
        if let Some(first) = files.first() {
            remember_picker_id(&id, first);
        }
        return w3cos_core::promise::resolve(vec![Value::array(
            files
                .into_iter()
                .map(|path| file_handle(path, "read"))
                .collect(),
        )]);
    }
    match crate::file_picker_host::pick_open(
        open_dialog_options(&options, filter.native.clone()),
        multiple,
    ) {
        Ok(files) => {
            let files: Vec<PathBuf> = files
                .into_iter()
                .filter(|path| path.is_file() && file_matches_filter(path, &filter))
                .collect();
            if files.is_empty() {
                return rejected(
                    "AbortError",
                    "the file picker found no files in the chosen directory",
                );
            }
            if let Some(first) = files.first() {
                remember_picker_id(&id, first);
            }
            w3cos_core::promise::resolve(vec![Value::array(
                files
                    .into_iter()
                    .map(|path| file_handle(path, "read"))
                    .collect(),
            )])
        }
        Err(error) => map_picker_error(error),
    }
}

pub fn show_save_file_picker(options: Value) -> Value {
    if let Err(rejected) = require_file_system() {
        return rejected;
    }
    if let Err(rejected) = picker_host_override() {
        return rejected;
    }
    let filter = match parse_accept_filters(&options) {
        Ok(filter) => filter,
        Err(error) => return throw_or_reject_type_error(error),
    };
    let name = options.get_property("suggestedName").to_js_string();
    let name = if valid_child_name(&name) {
        name
    } else {
        "untitled".into()
    };
    let id = picker_id(&options);
    if let Some(path) = NATIVE_SAVE_PATH.with(|slot| slot.borrow().clone()) {
        if let Err(rejected) = create_empty_file(&path) {
            return rejected;
        }
        remember_picker_id(&id, &path);
        return w3cos_core::promise::resolve(vec![file_handle(path, "readwrite")]);
    }
    if let Some(root) = granted_search_root(&options).or_else(native_root) {
        let path = root.join(&name);
        if let Err(rejected) = create_empty_file(&path) {
            return rejected;
        }
        remember_picker_id(&id, &path);
        return w3cos_core::promise::resolve(vec![file_handle(path, "readwrite")]);
    }
    match crate::file_picker_host::pick_save(save_dialog_options(&options, &name, filter.native)) {
        Ok(path) => {
            if let Err(rejected) = create_empty_file(&path) {
                return rejected;
            }
            remember_picker_id(&id, &path);
            w3cos_core::promise::resolve(vec![file_handle(path, "readwrite")])
        }
        Err(error) => map_picker_error(error),
    }
}

pub fn opfs_root_value() -> Result<Value, Value> {
    warning();
    let path = opfs_root_path();
    directory_handle_at(path)
}

/// Directory handle rooted at `path`. Create failure is `NotAllowedError`.
pub(crate) fn directory_handle_at(path: PathBuf) -> Result<Value, Value> {
    std::fs::create_dir_all(&path)
        .map(|_| directory_value(path))
        .map_err(|err| error("NotAllowedError", &err.to_string()))
}

pub fn reset() {
    VALUES.with(|values| {
        for value in values
            .borrow_mut()
            .drain(..)
            .filter_map(|value| upgrade_realm_object(&value))
        {
            for name in CLASS_NAMES {
                for member in class_members(name) {
                    value.set_property(member, Value::Undefined);
                }
            }
            for reference in [
                "__w3cos_path",
                "__w3cos_mode",
                "__w3cos_symbol_async_iterator",
                "__w3cos_symbol_asyncIterator",
                "close",
                "next",
            ] {
                value.set_property(reference, Value::Undefined);
            }
        }
    });
    let classes = CLASSES.with(|classes| std::mem::take(&mut *classes.borrow_mut()));
    for class in classes.into_values() {
        disconnect_realm_class(class);
    }
    WARNING_EMITTED.with(|warned| warned.set(false));
    NATIVE_ROOT.with(|slot| *slot.borrow_mut() = None);
    NATIVE_QUOTA.with(|quota| quota.set(None));
    NATIVE_OPEN_FILES.with(|slot| *slot.borrow_mut() = None);
    NATIVE_SAVE_PATH.with(|slot| *slot.borrow_mut() = None);
    PICKER_ABORTED.with(|slot| slot.set(false));
    PICKER_UNAVAILABLE.with(|slot| slot.set(false));
    LAST_PICKER_DIR.with(|slot| slot.borrow_mut().clear());
    OPFS_ROOT.with(|slot| *slot.borrow_mut() = None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opfs_handles_write_and_read_files() {
        let root = opfs_root_value().unwrap();
        let file = Rc::new(RefCell::new(Value::Undefined));
        let file_for_callback = Rc::clone(&file);
        root.call_method(
            "getFileHandle",
            vec![
                Value::string("behavior-test.txt"),
                Value::object(HashMap::from([("create".into(), Value::Bool(true))])),
            ],
        )
        .call_method(
            "then",
            vec![Value::function(move |_, args| {
                *file_for_callback.borrow_mut() = args[0].clone();
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        let writable = Rc::new(RefCell::new(Value::Undefined));
        let writable_for_callback = Rc::clone(&writable);
        file.borrow()
            .call_method("createWritable", Vec::new())
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    *writable_for_callback.borrow_mut() = args[0].clone();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        writable
            .borrow()
            .call_method("write", vec![Value::string("hello")]);
        assert_eq!(
            std::fs::read_to_string(opfs_root_path().join("behavior-test.txt")).unwrap(),
            "hello"
        );
    }

    #[test]
    fn handles_streams_iterators_and_classes_are_realm_owned() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        let old_directory_class = class_for("FileSystemDirectoryHandle");
        let old_stream_class = class_for("FileSystemWritableFileStream");
        let root = opfs_root_value().unwrap();
        let path = opfs_root_path().join("realm-owned-test.txt");
        let file = file_value(path.clone());
        let writable = writable_value(path, false);
        let iterator = async_iterator(vec![file.clone()]);
        let file_weak = crate::jsdom::weak_realm_object(&file);
        let iterator_weak = crate::jsdom::weak_realm_object(&iterator);

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        assert!(old_directory_class.get_property("prototype").is_undefined());
        assert!(old_stream_class.get_property("prototype").is_undefined());
        assert!(!old_directory_class.strict_eq(&class_for("FileSystemDirectoryHandle")));
        assert!(root.get_property("getFileHandle").is_undefined());
        assert!(root.get_property("__w3cos_path").is_undefined());
        assert!(file.get_property("getFile").is_undefined());
        assert!(file.get_property("move").is_undefined());
        assert!(writable.get_property("write").is_undefined());
        assert!(writable.get_property("close").is_undefined());
        assert!(iterator.get_property("next").is_undefined());

        drop(root);
        drop(file);
        drop(writable);
        drop(iterator);
        assert!(file_weak.upgrade().is_none());
        assert!(iterator_weak.upgrade().is_none());
    }

    #[test]
    fn native_directory_picker_is_permissioned_and_enforces_quota() {
        crate::capability_gate::reset();
        let root = std::env::temp_dir().join(format!("w3cos-native-fs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("note.txt"), "kept").unwrap();
        set_native_directory(Some(root.clone()));
        set_native_quota(Some(4));

        let denied = std::rc::Rc::new(RefCell::new(String::new()));
        let denied_for_catch = std::rc::Rc::clone(&denied);
        show_directory_picker(Value::Undefined).call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *denied_for_catch.borrow_mut() = args[0].get_property("name").to_js_string();
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        assert_eq!(&*denied.borrow(), "NotAllowedError");

        crate::capability_gate::grant("file-system");
        let directory = std::rc::Rc::new(RefCell::new(Value::Undefined));
        let directory_for_then = std::rc::Rc::clone(&directory);
        show_directory_picker(Value::Undefined).call_method(
            "then",
            vec![Value::function(move |_, args| {
                *directory_for_then.borrow_mut() = args[0].clone();
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        assert_eq!(
            directory.borrow().get_property("kind").to_js_string(),
            "directory"
        );

        let files = std::rc::Rc::new(RefCell::new(Value::Undefined));
        let files_for_then = std::rc::Rc::clone(&files);
        show_open_file_picker(Value::Undefined).call_method(
            "then",
            vec![Value::function(move |_, args| {
                *files_for_then.borrow_mut() = args[0].clone();
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        assert_eq!(
            files
                .borrow()
                .get_property("0")
                .get_property("name")
                .to_js_string(),
            "note.txt"
        );

        let saved = std::rc::Rc::new(RefCell::new(Value::Undefined));
        let saved_for_then = std::rc::Rc::clone(&saved);
        show_save_file_picker(Value::object(HashMap::from([(
            "suggestedName".into(),
            Value::string("fresh.txt"),
        )])))
        .call_method(
            "then",
            vec![Value::function(move |_, args| {
                *saved_for_then.borrow_mut() = args[0].clone();
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        let writable = std::rc::Rc::new(RefCell::new(Value::Undefined));
        let writable_for_then = std::rc::Rc::clone(&writable);
        saved
            .borrow()
            .call_method("createWritable", vec![])
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    *writable_for_then.borrow_mut() = args[0].clone();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        let quota = std::rc::Rc::new(RefCell::new(String::new()));
        let quota_for_catch = std::rc::Rc::clone(&quota);
        writable
            .borrow()
            .call_method("write", vec![Value::string("too-big")])
            .call_method(
                "catch",
                vec![Value::function(move |_, args| {
                    *quota_for_catch.borrow_mut() = args[0].get_property("name").to_js_string();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        assert_eq!(&*quota.borrow(), "QuotaExceededError");
        set_native_directory(None);
        set_native_quota(None);
        crate::capability_gate::reset();
        let _ = std::fs::remove_dir_all(&root);
    }

    fn await_ok(promise: Value) -> Value {
        let result = Rc::new(RefCell::new(Value::Undefined));
        let error = Rc::new(RefCell::new(None::<String>));
        let result_then = Rc::clone(&result);
        let error_catch = Rc::clone(&error);
        promise.call_method(
            "then",
            vec![Value::function(move |_, args| {
                *result_then.borrow_mut() = args[0].clone();
                Value::Undefined
            })],
        );
        promise.call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *error_catch.borrow_mut() = Some(args[0].get_property("name").to_js_string());
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        assert_eq!(error.borrow().as_deref(), None);
        result.borrow().clone()
    }

    fn await_name(promise: Value) -> String {
        let name = Rc::new(RefCell::new(String::new()));
        let name_catch = Rc::clone(&name);
        promise.call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *name_catch.borrow_mut() = args[0].get_property("name").to_js_string();
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        name.borrow().clone()
    }

    fn await_permission(handle: &Value, mode: &str) -> String {
        await_ok(handle.call_method(
            "queryPermission",
            vec![Value::object(HashMap::from([(
                "mode".into(),
                Value::string(mode),
            )]))],
        ))
        .to_js_string()
    }

    fn temp_picker_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "w3cos-picker-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn picker_cancellation_and_unavailable_host_overrides_are_truthful() {
        crate::capability_gate::reset();
        crate::capability_gate::grant("file-system");
        set_picker_aborted(true);
        assert_eq!(
            await_name(show_open_file_picker(Value::Undefined)),
            "AbortError"
        );
        set_picker_aborted(false);
        set_picker_unavailable(true);
        assert_eq!(
            await_name(show_directory_picker(Value::Undefined)),
            "NotSupportedError"
        );
        set_picker_unavailable(false);
        assert_eq!(
            await_name(show_save_file_picker(Value::Undefined)),
            if crate::file_picker_host::native_adapter_enabled() {
                "AbortError"
            } else {
                "NotSupportedError"
            }
        );
        crate::capability_gate::reset();
    }

    #[test]
    fn open_picker_honors_multiple_types_and_start_in() {
        crate::capability_gate::reset();
        crate::capability_gate::grant("file-system");
        let root = temp_picker_root("open");
        let nested = root.join("docs");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join("skip.bin"), [1]).unwrap();
        std::fs::write(nested.join("one.txt"), "one").unwrap();
        std::fs::write(nested.join("two.md"), "two").unwrap();
        std::fs::write(nested.join("three.txt"), "three").unwrap();
        set_native_directory(Some(root.clone()));

        let start = await_ok(show_directory_picker(Value::object(HashMap::from([(
            "mode".into(),
            Value::string("read"),
        )]))));
        let nested_handle =
            await_ok(start.call_method("getDirectoryHandle", vec![Value::string("docs")]));
        let files = await_ok(show_open_file_picker(Value::object(HashMap::from([
            ("multiple".into(), Value::Bool(true)),
            ("excludeAcceptAllOption".into(), Value::Bool(true)),
            ("startIn".into(), nested_handle.clone()),
            (
                "types".into(),
                Value::array(vec![Value::object(HashMap::from([
                    ("description".into(), Value::string("Text")),
                    (
                        "accept".into(),
                        Value::object(HashMap::from([(
                            "text/plain".into(),
                            Value::array(vec![Value::string(".txt")]),
                        )])),
                    ),
                ]))]),
            ),
        ]))));
        assert_eq!(files.get_property("length").to_u32(), 2);
        assert_eq!(
            files.get_property("0").get_property("name").to_js_string(),
            "one.txt"
        );
        assert_eq!(
            files.get_property("1").get_property("name").to_js_string(),
            "three.txt"
        );
        assert_eq!(
            await_permission(&files.get_property("0"), "read"),
            "granted"
        );
        assert_eq!(
            await_permission(&files.get_property("0"), "readwrite"),
            "denied"
        );
        assert_eq!(
            await_name(
                files
                    .get_property("0")
                    .call_method("createWritable", vec![])
            ),
            "NotAllowedError"
        );

        let thrown = w3cos_core::catch_js(|| {
            show_open_file_picker(Value::object(HashMap::from([(
                "excludeAcceptAllOption".into(),
                Value::Bool(true),
            )])))
        })
        .unwrap_err();
        assert_eq!(thrown.get_property("name").to_js_string(), "TypeError");

        set_native_directory(None);
        crate::capability_gate::reset();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn directory_and_save_pickers_read_and_write_the_chosen_path() {
        crate::capability_gate::reset();
        crate::capability_gate::grant("file-system");
        let root = temp_picker_root("rw");
        std::fs::write(root.join("seed.txt"), "seed").unwrap();
        set_native_directory(Some(root.clone()));

        let read_dir = await_ok(show_directory_picker(Value::object(HashMap::from([(
            "mode".into(),
            Value::string("read"),
        )]))));
        assert_eq!(await_permission(&read_dir, "readwrite"), "denied");
        assert_eq!(
            await_name(read_dir.call_method(
                "getFileHandle",
                vec![
                    Value::string("created.txt"),
                    Value::object(HashMap::from([("create".into(), Value::Bool(true))])),
                ],
            )),
            "NotAllowedError"
        );

        let write_dir = await_ok(show_directory_picker(Value::object(HashMap::from([(
            "mode".into(),
            Value::string("readwrite"),
        )]))));
        let child = await_ok(write_dir.call_method(
            "getFileHandle",
            vec![
                Value::string("created.txt"),
                Value::object(HashMap::from([("create".into(), Value::Bool(true))])),
            ],
        ));
        let writable = await_ok(child.call_method("createWritable", vec![]));
        writable.call_method("write", vec![Value::string("from-dir")]);
        w3cos_core::promise::drain_microtasks();
        assert_eq!(
            std::fs::read_to_string(root.join("created.txt")).unwrap(),
            "from-dir"
        );

        let saved = await_ok(show_save_file_picker(Value::object(HashMap::from([
            ("suggestedName".into(), Value::string("out.txt")),
            (
                "types".into(),
                Value::array(vec![Value::object(HashMap::from([
                    ("description".into(), Value::string("Text")),
                    (
                        "accept".into(),
                        Value::object(HashMap::from([(
                            "text/plain".into(),
                            Value::string(".txt"),
                        )])),
                    ),
                ]))]),
            ),
        ]))));
        assert_eq!(saved.get_property("name").to_js_string(), "out.txt");
        let saved_writable = await_ok(saved.call_method("createWritable", vec![]));
        saved_writable.call_method("write", vec![Value::string("saved")]);
        w3cos_core::promise::drain_microtasks();
        assert_eq!(
            std::fs::read_to_string(root.join("out.txt")).unwrap(),
            "saved"
        );
        let file = await_ok(saved.call_method("getFile", vec![]));
        assert_eq!(file.get_property("name").to_js_string(), "out.txt");

        set_native_open_files(Some(vec![root.join("seed.txt")]));
        let injected = await_ok(show_open_file_picker(Value::Undefined));
        assert_eq!(
            injected
                .get_property("0")
                .get_property("name")
                .to_js_string(),
            "seed.txt"
        );
        let contents = await_ok(injected.get_property("0").call_method("getFile", vec![]));
        assert_eq!(contents.call_method("text", vec![]).to_js_string(), "seed");

        set_native_open_files(None);
        set_native_directory(None);
        crate::capability_gate::reset();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn feature_gate_exposes_a_named_backend() {
        let name = crate::file_picker_host::backend_name();
        if crate::file_picker_host::native_adapter_enabled() {
            assert_ne!(name, "none");
        } else {
            assert_eq!(name, "none");
        }
    }
}
