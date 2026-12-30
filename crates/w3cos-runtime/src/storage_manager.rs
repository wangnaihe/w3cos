//! Desktop Storage Manager adapter for `navigator.storage`.
//!
//! `estimate()` reports live `usage` / `quota` from the host volume and the
//! runtime's actual storage roots (OPFS, IndexedDB, `localStorage`, persisted
//! cookies). Nothing here invents a zero quota: a missing adapter is
//! [`EstimateError::Unsupported`] and an unreadable root or volume query is
//! [`EstimateError::Unreadable`].
//!
//! `persist()` / `persisted()` reflect a real durable pin. The call returns
//! `true` only after an explicit `persistent-storage` grant and a successful
//! write to the host storage root (OPFS is moved out of the temp default).
//! A missing grant, or a host that cannot pin the roots, returns `false`.
//!
//! Tests inject results with [`install_estimate`], [`install_unreadable`] and
//! [`install_unsupported`]. [`set_durable_root`] points persist/estimate at a
//! temp tree so unit tests do not walk `~/.w3cos`. Live `statvfs` /
//! `GetDiskFreeSpaceEx` still run against the isolated tree.

use std::cell::{Cell, RefCell};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MARKER_NAME: &str = ".w3cos-persistent-storage";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EstimateError {
    Unsupported(&'static str),
    Unreadable(&'static str),
}

impl EstimateError {
    pub fn name(self) -> &'static str {
        match self {
            Self::Unsupported(_) => "NotSupportedError",
            Self::Unreadable(_) => "NotReadableError",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Unsupported(message) | Self::Unreadable(message) => message,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Estimate {
    pub usage: u64,
    pub quota: u64,
    pub indexed_db: u64,
    pub file_system: u64,
    pub local_storage: u64,
    pub cookies: u64,
}

#[derive(Clone, Debug)]
enum Override {
    Estimate(Estimate),
    Unreadable(&'static str),
    Unsupported(&'static str),
}

thread_local! {
    static OVERRIDE: RefCell<Option<Override>> = const { RefCell::new(None) };
    static DURABLE_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static INDEXED_DB_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static LOCAL_STORAGE_PATH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static COOKIE_PATH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static PERSISTED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Point persist/estimate at `path` instead of the process-default app root.
pub fn set_durable_root(path: Option<PathBuf>) {
    DURABLE_ROOT.with(|slot| *slot.borrow_mut() = path);
    PERSISTED.with(|slot| slot.set(None));
}

/// Point usage accounting at isolated IndexedDB / localStorage / cookie files.
pub fn set_storage_roots(
    indexed_db: Option<PathBuf>,
    local_storage: Option<PathBuf>,
    cookies: Option<PathBuf>,
) {
    INDEXED_DB_ROOT.with(|slot| *slot.borrow_mut() = indexed_db);
    LOCAL_STORAGE_PATH.with(|slot| *slot.borrow_mut() = local_storage);
    COOKIE_PATH.with(|slot| *slot.borrow_mut() = cookies);
}

/// Inject a measured estimate. Live volume queries are skipped.
pub fn install_estimate(estimate: Estimate) {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Override::Estimate(estimate)));
}

/// Force `estimate()` to reject `NotReadableError`.
pub fn install_unreadable(message: &'static str) {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Override::Unreadable(message)));
}

/// Force `estimate()` to reject `NotSupportedError`.
pub fn install_unsupported(message: &'static str) {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Override::Unsupported(message)));
}

/// Drop injected results, durable-root overrides and the cached persist flag.
pub fn reset() {
    OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    DURABLE_ROOT.with(|slot| *slot.borrow_mut() = None);
    INDEXED_DB_ROOT.with(|slot| *slot.borrow_mut() = None);
    LOCAL_STORAGE_PATH.with(|slot| *slot.borrow_mut() = None);
    COOKIE_PATH.with(|slot| *slot.borrow_mut() = None);
    PERSISTED.with(|slot| slot.set(None));
    crate::file_system_web::set_opfs_root(None);
}

pub fn estimate() -> Result<Estimate, EstimateError> {
    match OVERRIDE.with(|slot| slot.borrow().clone()) {
        Some(Override::Estimate(estimate)) => return Ok(estimate),
        Some(Override::Unreadable(message)) => {
            return Err(EstimateError::Unreadable(message));
        }
        Some(Override::Unsupported(message)) => {
            return Err(EstimateError::Unsupported(message));
        }
        None => {}
    }

    let indexed_db = path_size(&indexed_db_path())?;
    let file_system = path_size(&crate::file_system_web::opfs_root_path())?;
    let local_storage = path_size(&local_storage_path())?;
    let cookies = cookie_path()
        .map(|path| path_size(&path))
        .transpose()?
        .unwrap_or(0);
    let usage = indexed_db
        .saturating_add(file_system)
        .saturating_add(local_storage)
        .saturating_add(cookies);
    let available = volume_available(&volume_path()?)?;
    Ok(Estimate {
        usage,
        quota: usage.saturating_add(available),
        indexed_db,
        file_system,
        local_storage,
        cookies,
    })
}

pub fn persisted() -> bool {
    if let Some(cached) = PERSISTED.with(Cell::get) {
        return cached;
    }
    let granted = marker_path().is_file();
    PERSISTED.with(|slot| slot.set(Some(granted)));
    granted
}

/// Pin origin storage to the durable host root.
///
/// Returns `true` when storage is already pinned, or when
/// `persistent-storage` is granted and the host accepts the pin. This never
/// invents a grant.
pub fn persist() -> bool {
    if persisted() {
        return true;
    }
    if !crate::capability_gate::is_granted("persistent-storage") {
        return false;
    }
    match pin_durable_storage() {
        Ok(()) => {
            PERSISTED.with(|slot| slot.set(Some(true)));
            true
        }
        Err(_) => false,
    }
}

fn pin_durable_storage() -> io::Result<()> {
    let durable = durable_root();
    fs::create_dir_all(&durable)?;
    let opfs_durable = durable.join("opfs");
    let current = crate::file_system_web::opfs_root_path();
    relocate_opfs(&current, &opfs_durable)?;
    crate::file_system_web::set_opfs_root(Some(opfs_durable));
    fs::write(durable.join(MARKER_NAME), b"1")?;
    Ok(())
}

fn relocate_opfs(from: &Path, to: &Path) -> io::Result<()> {
    if from == to {
        fs::create_dir_all(to)?;
        return Ok(());
    }
    fs::create_dir_all(to)?;
    if from.exists() && from.is_dir() && from != to {
        copy_dir_contents(from, to)?;
    }
    Ok(())
}

fn copy_dir_contents(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let meta = match fs::symlink_metadata(&source) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if meta.file_type().is_symlink() || meta.is_file() {
            fs::copy(&source, &destination)?;
        } else if meta.is_dir() {
            fs::create_dir_all(&destination)?;
            copy_dir_contents(&source, &destination)?;
        }
    }
    Ok(())
}

fn indexed_db_path() -> PathBuf {
    INDEXED_DB_ROOT
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(crate::indexed_db::current_base_dir)
}

fn local_storage_path() -> PathBuf {
    LOCAL_STORAGE_PATH
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(crate::storage::persist_path)
}

fn cookie_path() -> Option<PathBuf> {
    COOKIE_PATH
        .with(|slot| slot.borrow().clone())
        .or_else(crate::cookie_store_web::persistence_path)
}

fn durable_root() -> PathBuf {
    if let Some(path) = DURABLE_ROOT.with(|slot| slot.borrow().clone()) {
        return path;
    }
    local_storage_path()
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(default_home_root)
}

fn default_home_root() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".w3cos")
}

fn marker_path() -> PathBuf {
    durable_root().join(MARKER_NAME)
}

fn volume_path() -> Result<PathBuf, EstimateError> {
    let candidates = [
        DURABLE_ROOT.with(|slot| slot.borrow().clone()),
        Some(durable_root()),
        Some(local_storage_path()),
        Some(indexed_db_path()),
        Some(crate::file_system_web::opfs_root_path()),
        Some(std::env::temp_dir()),
        Some(PathBuf::from(".")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Some(existing) = existing_ancestor(&candidate) {
            return Ok(existing.to_path_buf());
        }
    }
    Err(EstimateError::Unreadable(
        "no readable storage volume is available",
    ))
}

fn existing_ancestor(path: &Path) -> Option<&Path> {
    let mut current = path;
    loop {
        if current.exists() {
            return Some(current);
        }
        current = current.parent()?;
    }
}

/// Available bytes on the volume that contains `path` (or an existing ancestor).
pub(crate) fn volume_available_for(path: &Path) -> Result<u64, EstimateError> {
    let existing = existing_ancestor(path).ok_or(EstimateError::Unreadable(
        "no readable storage volume is available",
    ))?;
    volume_available(existing)
}

pub(crate) fn path_size(path: &Path) -> Result<u64, EstimateError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(_) => {
            return Err(EstimateError::Unreadable(
                "origin storage could not be read",
            ));
        }
    };
    if meta.file_type().is_symlink() || meta.is_file() {
        return Ok(meta.len());
    }
    if !meta.is_dir() {
        return Ok(0);
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => {
            return Err(EstimateError::Unreadable(
                "origin storage could not be read",
            ));
        }
    };
    let mut total = 0_u64;
    for entry in entries {
        let entry =
            entry.map_err(|_| EstimateError::Unreadable("origin storage could not be read"))?;
        total = total.saturating_add(path_size(&entry.path())?);
    }
    Ok(total)
}

fn volume_available(path: &Path) -> Result<u64, EstimateError> {
    volume_available_impl(path)
}

#[cfg(unix)]
fn volume_available_impl(path: &Path) -> Result<u64, EstimateError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| EstimateError::Unreadable("storage path contains an interior NUL"))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return Err(EstimateError::Unreadable(
            "host volume quota could not be read",
        ));
    }
    let stat = unsafe { stat.assume_init() };
    let fragment = if stat.f_frsize != 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    Ok(fragment.saturating_mul(stat.f_bavail as u64))
}

#[cfg(windows)]
fn volume_available_impl(path: &Path) -> Result<u64, EstimateError> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut available = 0_u64;
    let mut total = 0_u64;
    let mut free = 0_u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return Err(EstimateError::Unreadable(
            "host volume quota could not be read",
        ));
    }
    let _ = (total, free);
    Ok(available)
}

#[cfg(not(any(unix, windows)))]
fn volume_available_impl(_path: &Path) -> Result<u64, EstimateError> {
    Err(EstimateError::Unsupported(
        "this platform has no Storage Manager volume adapter",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolate() -> tempfile::TempDir {
        reset();
        crate::capability_gate::reset();
        let dir = tempfile::tempdir().unwrap();
        set_durable_root(Some(dir.path().to_path_buf()));
        set_storage_roots(
            Some(dir.path().join("indexeddb")),
            Some(dir.path().join("storage").join("local.json")),
            None,
        );
        crate::file_system_web::set_opfs_root(Some(dir.path().join("opfs-temp")));
        dir
    }

    #[test]
    fn live_volume_quota_is_nonzero() {
        let _dir = isolate();
        let estimate = estimate().expect("desktop volume query");
        assert!(
            estimate.quota > 0,
            "quota must come from the host volume, got {estimate:?}"
        );
        assert!(estimate.usage <= estimate.quota);
    }

    #[test]
    fn usage_counts_files_in_runtime_storage_roots() {
        let dir = isolate();
        fs::create_dir_all(dir.path().join("opfs-temp")).unwrap();
        fs::write(dir.path().join("opfs-temp").join("blob.bin"), [0_u8; 32]).unwrap();
        fs::create_dir_all(dir.path().join("indexeddb")).unwrap();
        fs::write(dir.path().join("indexeddb").join("db.sqlite3"), [1_u8; 16]).unwrap();
        fs::create_dir_all(dir.path().join("storage")).unwrap();
        fs::write(dir.path().join("storage").join("local.json"), [2_u8; 8]).unwrap();

        let estimate = estimate().expect("measured estimate");
        assert_eq!(estimate.file_system, 32);
        assert_eq!(estimate.indexed_db, 16);
        assert_eq!(estimate.local_storage, 8);
        assert_eq!(estimate.usage, 56);
        assert!(estimate.quota >= 56);
        reset();
    }

    #[test]
    fn missing_roots_count_as_zero_usage_not_as_a_fabricated_quota() {
        let _dir = isolate();
        let estimate = estimate().expect("empty isolated roots");
        assert_eq!(estimate.usage, 0);
        assert_eq!(estimate.file_system, 0);
        assert_eq!(estimate.indexed_db, 0);
        assert!(estimate.quota > 0);
        reset();
    }

    #[test]
    fn unreadable_and_unsupported_injection_fail_explicitly() {
        let _dir = isolate();
        install_unreadable("origin storage could not be read");
        let error = estimate().expect_err("unreadable");
        assert_eq!(error.name(), "NotReadableError");
        install_unsupported("this platform has no Storage Manager volume adapter");
        let error = estimate().expect_err("unsupported");
        assert_eq!(error.name(), "NotSupportedError");
        reset();
    }

    #[test]
    fn persist_without_grant_stays_false_and_does_not_write_a_marker() {
        let dir = isolate();
        assert!(!persisted());
        assert!(!persist());
        assert!(!persisted());
        assert!(!dir.path().join(MARKER_NAME).exists());
        assert_eq!(
            crate::file_system_web::opfs_root_path(),
            dir.path().join("opfs-temp")
        );
        reset();
    }

    #[test]
    fn persist_with_grant_pins_opfs_and_writes_a_marker() {
        let dir = isolate();
        fs::create_dir_all(dir.path().join("opfs-temp")).unwrap();
        fs::write(dir.path().join("opfs-temp").join("kept.txt"), b"opfs").unwrap();
        crate::capability_gate::grant("persistent-storage");
        assert!(persist());
        assert!(persisted());
        assert!(dir.path().join(MARKER_NAME).is_file());
        assert_eq!(
            crate::file_system_web::opfs_root_path(),
            dir.path().join("opfs")
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("opfs").join("kept.txt")).unwrap(),
            "opfs"
        );
        reset();
    }

    #[test]
    fn persist_stays_true_after_a_successful_pin_without_regranting() {
        let dir = isolate();
        crate::capability_gate::grant("persistent-storage");
        assert!(persist());
        crate::capability_gate::reset();
        set_durable_root(Some(dir.path().to_path_buf()));
        assert!(!crate::capability_gate::is_granted("persistent-storage"));
        assert!(persisted());
        assert!(persist());
        assert!(dir.path().join(MARKER_NAME).is_file());
        reset();
    }

    #[test]
    fn persist_returns_false_when_the_durable_root_cannot_be_written() {
        let dir = isolate();
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, b"not-a-directory").unwrap();
        set_durable_root(Some(blocked));
        crate::capability_gate::grant("persistent-storage");
        assert!(!persist());
        assert!(!persisted());
        reset();
    }
}
