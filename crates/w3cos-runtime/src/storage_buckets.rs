//! Desktop Storage Buckets adapter for `navigator.storageBuckets`.
//!
//! Each named bucket lives in a durable directory isolated from other buckets
//! and from the default OPFS root. Metadata, expiry and the bucket-scoped OPFS
//! tree survive process restarts. Nothing here invents a quota: a missing
//! volume adapter is [`BucketError::Unsupported`] and an unreadable root is
//! [`BucketError::Unreadable`]. Writes that would exceed the live (or injected)
//! quota fail with [`BucketError::QuotaExceeded`] instead of succeeding.
//!
//! `persist()` / `persisted()` use the same `persistent-storage` grant as
//! Storage Manager. A missing grant, or a host that cannot write the pin,
//! returns `false`.
//!
//! Tests inject results with [`install_estimate`], [`install_quota`],
//! [`install_unreadable`] and [`install_unsupported`]. [`set_durable_root`]
//! points the adapter at a temp tree so unit tests do not walk `~/.w3cos`.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const BUCKETS_DIR: &str = "storage-buckets";
const META_NAME: &str = "meta.json";
const OPFS_DIR: &str = "opfs";
const PERSIST_MARKER: &str = ".persistent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BucketError {
    Unsupported(&'static str),
    Unreadable(&'static str),
    QuotaExceeded(&'static str),
}

impl BucketError {
    pub fn name(self) -> &'static str {
        match self {
            Self::Unsupported(_) => "NotSupportedError",
            Self::Unreadable(_) => "NotReadableError",
            Self::QuotaExceeded(_) => "QuotaExceededError",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Unsupported(message)
            | Self::Unreadable(message)
            | Self::QuotaExceeded(message) => message,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Estimate {
    pub usage: u64,
    pub quota: u64,
    pub file_system: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BucketMeta {
    #[serde(default)]
    expires: Option<f64>,
    #[serde(default)]
    persisted: bool,
}

#[derive(Clone, Debug)]
enum EstimateOverride {
    Estimate(Estimate),
    Unreadable(&'static str),
    Unsupported(&'static str),
}

thread_local! {
    static DURABLE_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static ESTIMATE_OVERRIDE: RefCell<Option<EstimateOverride>> =
        const { RefCell::new(None) };
    static QUOTA_OVERRIDE: RefCell<Option<u64>> = const { RefCell::new(None) };
}

/// Point bucket storage at `path` instead of the process-default app root.
pub fn set_durable_root(path: Option<PathBuf>) {
    DURABLE_ROOT.with(|slot| *slot.borrow_mut() = path);
}

/// Inject a measured estimate. Live volume queries are skipped.
pub fn install_estimate(estimate: Estimate) {
    ESTIMATE_OVERRIDE.with(|slot| {
        *slot.borrow_mut() = Some(EstimateOverride::Estimate(estimate));
    });
}

/// Cap bucket writes at `bytes`. `None` restores the live host volume quota.
pub fn install_quota(bytes: Option<u64>) {
    QUOTA_OVERRIDE.with(|slot| *slot.borrow_mut() = bytes);
}

/// Force `estimate()` to reject `NotReadableError`.
pub fn install_unreadable(message: &'static str) {
    ESTIMATE_OVERRIDE.with(|slot| {
        *slot.borrow_mut() = Some(EstimateOverride::Unreadable(message));
    });
}

/// Force `estimate()` to reject `NotSupportedError`.
pub fn install_unsupported(message: &'static str) {
    ESTIMATE_OVERRIDE.with(|slot| {
        *slot.borrow_mut() = Some(EstimateOverride::Unsupported(message));
    });
}

/// Drop injected results and durable-root overrides. Disk contents of a
/// previously isolated tree are left for the caller to remove.
pub fn reset() {
    DURABLE_ROOT.with(|slot| *slot.borrow_mut() = None);
    ESTIMATE_OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    QUOTA_OVERRIDE.with(|slot| *slot.borrow_mut() = None);
}

pub fn open(name: &str, expires: Option<f64>) -> Result<(), BucketError> {
    let dir = bucket_dir(name);
    fs::create_dir_all(dir.join(OPFS_DIR))
        .map_err(|_| BucketError::Unreadable("storage bucket namespace could not be created"))?;
    let mut meta = read_meta(&dir).unwrap_or_default();
    if let Some(expires) = expires {
        meta.expires = Some(expires);
    }
    write_meta(&dir, &meta)?;
    Ok(())
}

pub fn keys() -> Result<Vec<String>, BucketError> {
    let root = buckets_root();
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => {
            return Err(BucketError::Unreadable(
                "storage bucket namespace could not be read",
            ));
        }
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry
            .map_err(|_| BucketError::Unreadable("storage bucket namespace could not be read"))?;
        let file_type = entry
            .file_type()
            .map_err(|_| BucketError::Unreadable("storage bucket namespace could not be read"))?;
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        names.push(name.to_string());
    }
    names.sort();
    Ok(names)
}

pub fn delete(name: &str) -> Result<(), BucketError> {
    let dir = bucket_dir(name);
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(BucketError::Unreadable(
            "storage bucket namespace could not be deleted",
        )),
    }
}

pub fn expires(name: &str) -> Option<f64> {
    read_meta(&bucket_dir(name))
        .ok()
        .and_then(|meta| meta.expires)
}

pub fn set_expires(name: &str, expires: f64) -> Result<(), BucketError> {
    let dir = bucket_dir(name);
    if !dir.is_dir() {
        return Err(BucketError::Unreadable(
            "storage bucket namespace could not be read",
        ));
    }
    let mut meta = read_meta(&dir).unwrap_or_default();
    meta.expires = Some(expires);
    write_meta(&dir, &meta)
}

pub fn estimate(name: &str) -> Result<Estimate, BucketError> {
    match ESTIMATE_OVERRIDE.with(|slot| slot.borrow().clone()) {
        Some(EstimateOverride::Estimate(estimate)) => return Ok(estimate),
        Some(EstimateOverride::Unreadable(message)) => {
            return Err(BucketError::Unreadable(message));
        }
        Some(EstimateOverride::Unsupported(message)) => {
            return Err(BucketError::Unsupported(message));
        }
        None => {}
    }

    let dir = bucket_dir(name);
    let file_system = path_size(&dir.join(OPFS_DIR))?;
    let usage = path_size(&dir)?;
    let quota = quota_bytes(name)?;
    Ok(Estimate {
        usage,
        quota,
        file_system,
    })
}

pub fn persisted(name: &str) -> bool {
    if crate::storage_manager::persisted() {
        return true;
    }
    persist_marker(name).is_file()
        || read_meta(&bucket_dir(name))
            .ok()
            .is_some_and(|meta| meta.persisted)
}

/// Pin this bucket using the Storage Manager `persistent-storage` grant.
///
/// Returns `true` when the bucket (or origin) is already pinned, or when the
/// grant is present and the host accepts the pin. This never invents a grant.
pub fn persist(name: &str) -> bool {
    if persisted(name) {
        return true;
    }
    if !crate::capability_gate::is_granted("persistent-storage") {
        return false;
    }
    match pin_bucket(name) {
        Ok(()) => true,
        Err(_) => false,
    }
}

pub fn opfs_path(name: &str) -> PathBuf {
    bucket_dir(name).join(OPFS_DIR)
}

/// Ensure the bucket-scoped OPFS directory exists and return its path.
pub fn ensure_opfs(name: &str) -> Result<PathBuf, BucketError> {
    let path = opfs_path(name);
    fs::create_dir_all(&path).map_err(|_| {
        BucketError::Unreadable("storage bucket OPFS directory could not be created")
    })?;
    Ok(path)
}

/// Check a write of `new_len` bytes at `path` against this bucket's quota.
///
/// Paths outside every bucket namespace are allowed (`Ok`). A write that would
/// exceed quota is [`BucketError::QuotaExceeded`]. An unreadable bucket or
/// missing volume adapter fails explicitly instead of succeeding.
pub fn check_write(path: &Path, new_len: u64) -> Result<(), BucketError> {
    let Some(opfs) = bucket_opfs_root_for(path) else {
        return Ok(());
    };
    if !path.starts_with(&opfs) {
        return Err(BucketError::Unreadable(
            "bucket-scoped writes must stay inside the bucket OPFS directory",
        ));
    }
    let Some(name) = bucket_name_for(&opfs) else {
        return Ok(());
    };
    let quota = quota_bytes(&name)?;
    let current = path_size(&opfs)?;
    let existing = path.metadata().map(|meta| meta.len()).unwrap_or(0);
    let projected = current.saturating_sub(existing).saturating_add(new_len);
    if projected > quota {
        return Err(BucketError::QuotaExceeded(
            "the write exceeds the storage bucket quota",
        ));
    }
    Ok(())
}

fn pin_bucket(name: &str) -> io::Result<()> {
    let dir = bucket_dir(name);
    fs::create_dir_all(dir.join(OPFS_DIR))?;
    let mut meta = read_meta(&dir).unwrap_or_default();
    meta.persisted = true;
    let json = serde_json::to_vec_pretty(&meta)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let tmp = dir.join(format!("{META_NAME}.tmp"));
    fs::write(&tmp, json)?;
    fs::rename(&tmp, dir.join(META_NAME))?;
    fs::write(dir.join(PERSIST_MARKER), b"1")?;
    Ok(())
}

fn persist_marker(name: &str) -> PathBuf {
    bucket_dir(name).join(PERSIST_MARKER)
}

fn quota_bytes(name: &str) -> Result<u64, BucketError> {
    if let Some(bytes) = QUOTA_OVERRIDE.with(|slot| *slot.borrow()) {
        return Ok(bytes);
    }
    let usage = path_size(&bucket_dir(name))?;
    let available = volume_available(&volume_path()?)?;
    Ok(usage.saturating_add(available))
}

fn buckets_root() -> PathBuf {
    durable_root().join(BUCKETS_DIR)
}

fn bucket_dir(name: &str) -> PathBuf {
    buckets_root().join(name)
}

fn durable_root() -> PathBuf {
    if let Some(path) = DURABLE_ROOT.with(|slot| slot.borrow().clone()) {
        return path;
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".w3cos")
}

fn bucket_opfs_root_for(path: &Path) -> Option<PathBuf> {
    let root = buckets_root();
    let relative = path.strip_prefix(&root).ok()?;
    let mut components = relative.components();
    let name = components.next()?;
    let opfs = components.next()?;
    if opfs.as_os_str() != OPFS_DIR {
        return None;
    }
    Some(root.join(name.as_os_str()).join(OPFS_DIR))
}

fn bucket_name_for(opfs: &Path) -> Option<String> {
    opfs.parent()?
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
}

fn read_meta(dir: &Path) -> io::Result<BucketMeta> {
    let bytes = fs::read(dir.join(META_NAME))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn write_meta(dir: &Path, meta: &BucketMeta) -> Result<(), BucketError> {
    fs::create_dir_all(dir)
        .map_err(|_| BucketError::Unreadable("storage bucket namespace could not be created"))?;
    let json = serde_json::to_vec_pretty(meta)
        .map_err(|_| BucketError::Unreadable("storage bucket metadata could not be encoded"))?;
    let tmp = dir.join(format!("{META_NAME}.tmp"));
    fs::write(&tmp, json)
        .map_err(|_| BucketError::Unreadable("storage bucket metadata could not be written"))?;
    fs::rename(&tmp, dir.join(META_NAME))
        .map_err(|_| BucketError::Unreadable("storage bucket metadata could not be written"))?;
    Ok(())
}

fn path_size(path: &Path) -> Result<u64, BucketError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(_) => {
            return Err(BucketError::Unreadable(
                "storage bucket namespace could not be read",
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
            return Err(BucketError::Unreadable(
                "storage bucket namespace could not be read",
            ));
        }
    };
    let mut total = 0_u64;
    for entry in entries {
        let entry = entry
            .map_err(|_| BucketError::Unreadable("storage bucket namespace could not be read"))?;
        total = total.saturating_add(path_size(&entry.path())?);
    }
    Ok(total)
}

fn volume_path() -> Result<PathBuf, BucketError> {
    let candidates = [
        DURABLE_ROOT.with(|slot| slot.borrow().clone()),
        Some(durable_root()),
        Some(buckets_root()),
        Some(std::env::temp_dir()),
        Some(PathBuf::from(".")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Some(existing) = existing_ancestor(&candidate) {
            return Ok(existing.to_path_buf());
        }
    }
    Err(BucketError::Unreadable(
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

fn volume_available(path: &Path) -> Result<u64, BucketError> {
    volume_available_impl(path)
}

#[cfg(unix)]
fn volume_available_impl(path: &Path) -> Result<u64, BucketError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| BucketError::Unreadable("storage path contains an interior NUL"))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return Err(BucketError::Unreadable(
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
fn volume_available_impl(path: &Path) -> Result<u64, BucketError> {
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
        return Err(BucketError::Unreadable(
            "host volume quota could not be read",
        ));
    }
    let _ = (total, free);
    Ok(available)
}

#[cfg(not(any(unix, windows)))]
fn volume_available_impl(_path: &Path) -> Result<u64, BucketError> {
    Err(BucketError::Unsupported(
        "this platform has no Storage Buckets volume adapter",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolate() -> tempfile::TempDir {
        reset();
        crate::capability_gate::reset();
        crate::storage_manager::reset();
        let dir = tempfile::tempdir().unwrap();
        set_durable_root(Some(dir.path().to_path_buf()));
        crate::storage_manager::set_durable_root(Some(dir.path().to_path_buf()));
        dir
    }

    #[test]
    fn open_keys_delete_survive_a_reload_from_disk() {
        let dir = isolate();
        open("app-data", Some(1234.0)).unwrap();
        assert_eq!(keys().unwrap(), vec!["app-data".to_string()]);
        assert_eq!(expires("app-data"), Some(1234.0));
        assert!(dir.path().join(BUCKETS_DIR).join("app-data").is_dir());

        DURABLE_ROOT.with(|slot| {
            *slot.borrow_mut() = Some(dir.path().to_path_buf());
        });
        assert_eq!(keys().unwrap(), vec!["app-data".to_string()]);
        assert_eq!(expires("app-data"), Some(1234.0));

        delete("app-data").unwrap();
        assert!(keys().unwrap().is_empty());
        assert!(!dir.path().join(BUCKETS_DIR).join("app-data").exists());
        reset();
    }

    #[test]
    fn namespaces_are_isolated_from_each_other_and_from_default_opfs() {
        let _dir = isolate();
        open("alpha", None).unwrap();
        open("beta", None).unwrap();
        let alpha = opfs_path("alpha");
        let beta = opfs_path("beta");
        fs::create_dir_all(&alpha).unwrap();
        fs::create_dir_all(&beta).unwrap();
        fs::write(alpha.join("secret.txt"), b"alpha").unwrap();
        fs::write(beta.join("secret.txt"), b"beta").unwrap();

        assert_eq!(
            fs::read_to_string(alpha.join("secret.txt")).unwrap(),
            "alpha"
        );
        assert_eq!(fs::read_to_string(beta.join("secret.txt")).unwrap(), "beta");
        assert_ne!(alpha, beta);
        assert!(!alpha.starts_with(&crate::file_system_web::opfs_root_path()));
        assert!(!beta.starts_with(&crate::file_system_web::opfs_root_path()));
        assert!(!crate::file_system_web::opfs_root_path().starts_with(&buckets_root()));
        reset();
    }

    #[test]
    fn live_volume_quota_is_nonzero_and_usage_counts_bucket_files() {
        let dir = isolate();
        open("app-data", None).unwrap();
        fs::write(opfs_path("app-data").join("blob.bin"), [0_u8; 32]).unwrap();
        let estimate = estimate("app-data").expect("desktop volume query");
        assert!(
            estimate.quota > 0,
            "quota must come from the host volume, got {estimate:?}"
        );
        assert_eq!(estimate.file_system, 32);
        assert!(estimate.usage >= 32);
        assert!(estimate.usage <= estimate.quota);
        let _ = dir;
        reset();
    }

    #[test]
    fn injected_quota_rejects_writes_that_would_exceed_it() {
        let _dir = isolate();
        open("app-data", None).unwrap();
        install_quota(Some(4));
        let path = opfs_path("app-data").join("blob.bin");
        let error = check_write(&path, 8).expect_err("over quota");
        assert_eq!(error.name(), "QuotaExceededError");
        assert!(!path.exists());
        check_write(&path, 4).expect("at quota");
        fs::write(&path, [0_u8; 4]).unwrap();
        reset();
    }

    #[test]
    fn persist_without_grant_stays_false_and_does_not_write_a_marker() {
        let dir = isolate();
        open("app-data", None).unwrap();
        assert!(!persisted("app-data"));
        assert!(!persist("app-data"));
        assert!(!persisted("app-data"));
        assert!(
            !dir.path()
                .join(BUCKETS_DIR)
                .join("app-data")
                .join(PERSIST_MARKER)
                .exists()
        );
        reset();
    }

    #[test]
    fn persist_with_grant_writes_a_marker_and_stays_true_without_regranting() {
        let dir = isolate();
        open("app-data", None).unwrap();
        crate::capability_gate::grant("persistent-storage");
        assert!(persist("app-data"));
        assert!(persisted("app-data"));
        assert!(
            dir.path()
                .join(BUCKETS_DIR)
                .join("app-data")
                .join(PERSIST_MARKER)
                .is_file()
        );
        crate::capability_gate::reset();
        set_durable_root(Some(dir.path().to_path_buf()));
        assert!(!crate::capability_gate::is_granted("persistent-storage"));
        assert!(persisted("app-data"));
        assert!(persist("app-data"));
        reset();
    }

    #[test]
    fn persist_returns_false_when_the_bucket_root_cannot_be_written() {
        let dir = isolate();
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, b"not-a-directory").unwrap();
        set_durable_root(Some(blocked));
        crate::capability_gate::grant("persistent-storage");
        assert!(!persist("app-data"));
        assert!(!persisted("app-data"));
        reset();
    }

    #[test]
    fn injected_estimate_is_not_replaced_with_zeros() {
        let _dir = isolate();
        open("app-data", None).unwrap();
        install_estimate(Estimate {
            usage: 11,
            quota: 4096,
            file_system: 11,
        });
        let estimate = estimate("app-data").expect("injected");
        assert_eq!(estimate.usage, 11);
        assert_eq!(estimate.quota, 4096);
        assert_eq!(estimate.file_system, 11);
        reset();
    }

    #[test]
    fn unreadable_and_unsupported_injection_fail_explicitly() {
        let _dir = isolate();
        open("app-data", None).unwrap();
        install_unreadable("storage bucket namespace could not be read");
        let error = estimate("app-data").expect_err("unreadable");
        assert_eq!(error.name(), "NotReadableError");
        install_unsupported("this platform has no Storage Buckets volume adapter");
        let error = estimate("app-data").expect_err("unsupported");
        assert_eq!(error.name(), "NotSupportedError");
        reset();
    }

    #[test]
    fn writes_outside_bucket_opfs_are_not_silently_accepted_as_bucket_writes() {
        let dir = isolate();
        open("app-data", None).unwrap();
        install_quota(Some(1));
        let outside = dir.path().join("escape.bin");
        check_write(&outside, 64).expect("non-bucket path is not this adapter's quota");
        reset();
    }
}
