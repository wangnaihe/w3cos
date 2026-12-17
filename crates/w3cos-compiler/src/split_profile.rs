//! Per-segment build profiles for split bundles.
//!
//! A split bundle (`esm_codegen::SplitBundle`) is a workspace of generated
//! library crates. Debug builds compile every segment at `opt-level = 0`,
//! which keeps the build short but runs the JavaScript an order of magnitude
//! slower than it needs to. Most of the run time is spent in a few modules, so
//! only the segments that contain a hot module are built at a higher level.
//!
//! The hot set is a list of module paths, never segment indices: segment
//! numbers change whenever the bundle is regenerated, module paths do not.
//!
//! * [`HotModules::parse`] reads the list (one path suffix per line, `#`
//!   comments), e.g. `out/vs/base/common/strings.js`.
//! * [`HotModules::from_symbolized_stacks`] builds the list from profiler
//!   samples: one stack per line, frames separated by `;`, innermost frame
//!   first, each frame a demangled symbol such as
//!   `w3cos_seg_6::m189::m189_Foo__ctor`. A sample is charged to the module of
//!   its innermost generated frame.
//! * [`SplitBundle::profile_overrides`] emits the
//!   `[profile.<profile>.package.<segment>]` tables for the workspace
//!   `Cargo.toml`.

use crate::esm_codegen::{SplitBundle, SplitSegment};
use std::collections::HashMap;
use std::path::Path;

/// A set of module paths, matched by trailing path components.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotModules {
    entries: Vec<String>,
}

fn normalize(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

impl HotModules {
    pub fn new(entries: impl IntoIterator<Item = String>) -> Self {
        let mut entries: Vec<String> = entries
            .into_iter()
            .map(|entry| normalize(&entry))
            .filter(|entry| !entry.is_empty())
            .collect();
        entries.sort();
        entries.dedup();
        Self { entries }
    }

    /// One path per line; blank lines and `#` comments are ignored.
    pub fn parse(text: &str) -> Self {
        Self::new(
            text.lines()
                .map(|line| line.split('#').next().unwrap_or("").to_string()),
        )
    }

    /// The list in the format [`HotModules::parse`] reads.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for entry in &self.entries {
            text.push_str(entry);
            text.push('\n');
        }
        text
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `path` ends with an entry on a path-component boundary, so the
    /// list keeps working when the project is checked out somewhere else.
    pub fn matches(&self, path: &Path) -> bool {
        let path = normalize(&path.to_string_lossy());
        self.entries.iter().any(|entry| {
            path == *entry
                || path
                    .strip_suffix(entry.as_str())
                    .is_some_and(|rest| rest.ends_with('/'))
        })
    }

    /// Rank modules by the samples whose innermost generated frame is in them
    /// and keep the smallest prefix covering `fraction` (0.0..=1.0) of the
    /// attributed samples. Samples with no generated frame are ignored.
    pub fn from_symbolized_stacks(stacks: &str, bundle: &SplitBundle, fraction: f64) -> Self {
        let mut path_of: HashMap<&str, &Path> = HashMap::new();
        for segment in &bundle.segments {
            for (namespace, path) in segment.modules.iter().zip(&segment.module_paths) {
                path_of.insert(namespace.as_str(), path.as_path());
            }
        }
        let mut counts: HashMap<&str, u64> = HashMap::new();
        let mut total = 0u64;
        for line in stacks.lines() {
            let Some(namespace) = line.split(';').find_map(generated_namespace) else {
                continue;
            };
            if let Some((namespace, _)) = path_of.get_key_value(namespace) {
                *counts.entry(namespace).or_default() += 1;
                total += 1;
            }
        }
        let mut ranked: Vec<(&str, u64)> = counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let wanted = (total as f64 * fraction.clamp(0.0, 1.0)).ceil() as u64;
        let mut covered = 0u64;
        let mut chosen = Vec::new();
        for (namespace, count) in ranked {
            if covered >= wanted {
                break;
            }
            covered += count;
            chosen.push(path_of[namespace].to_string_lossy().into_owned());
        }
        Self::new(chosen)
    }
}

/// `w3cos_seg_6::m189::...` (also inside `<...>` and after a `.so+off`
/// annotation) -> `m189`.
fn generated_namespace(frame: &str) -> Option<&str> {
    let start = frame.find("w3cos_seg_")?;
    let rest = &frame[start..];
    let rest = &rest[rest.find("::")? + 2..];
    let end = rest.find("::")?;
    let namespace = &rest[..end];
    let digits = namespace.strip_prefix('m')?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(namespace)
}

impl SplitSegment {
    /// Whether any module of this segment is in `hot`.
    pub fn is_hot(&self, hot: &HotModules) -> bool {
        self.module_paths.iter().any(|path| hot.matches(path))
    }
}

impl SplitBundle {
    /// Segments that contain at least one hot module.
    pub fn hot_segments<'a>(
        &'a self,
        hot: &'a HotModules,
    ) -> impl Iterator<Item = &'a SplitSegment> {
        self.segments
            .iter()
            .filter(move |segment| segment.is_hot(hot))
    }

    /// One `[profile.<profile>.package.<segment>]` table per segment:
    /// hot segments at `hot_opt_level`, the others at `segment_opt_level`
    /// (the profile's own level when `None`), and every segment with
    /// `debug-assertions = false` and `overflow-checks = true`.
    ///
    /// Generated code has no `unsafe` and no `debug_assert!`; what debug
    /// assertions add to it is the per-site alignment and null checks rustc
    /// inserts for raw-pointer derefs, which include every `Box` deref (each
    /// with its own panic location). Generated frames keep wide register
    /// banks in `Box<[T; N]>`, so the checks would sit on every register
    /// access. Integer overflow checks stay on. Append the tables to the
    /// workspace manifest instead of [`SplitBundle::profile_overrides`].
    pub fn segment_profiles(
        &self,
        hot: &HotModules,
        profile: &str,
        hot_opt_level: u8,
        segment_opt_level: Option<&str>,
    ) -> String {
        let mut out = String::new();
        for segment in &self.segments {
            out.push_str(&format!("\n[profile.{profile}.package.{}]\n", segment.name));
            if segment.is_hot(hot) {
                out.push_str(&format!("opt-level = {hot_opt_level}\n"));
            } else if let Some(level) = segment_opt_level {
                match level.parse::<u8>() {
                    Ok(level) => out.push_str(&format!("opt-level = {level}\n")),
                    Err(_) => out.push_str(&format!("opt-level = {level:?}\n")),
                }
            }
            out.push_str("debug-assertions = false\noverflow-checks = true\n");
        }
        out
    }

    /// `[profile.<profile>.package.<segment>]` tables raising the hot
    /// segments to `opt_level`; append them to the workspace manifest.
    pub fn profile_overrides(&self, hot: &HotModules, profile: &str, opt_level: u8) -> String {
        let mut out = String::new();
        for segment in self.hot_segments(hot) {
            out.push_str(&format!(
                "\n[profile.{profile}.package.{}]\nopt-level = {opt_level}\n",
                segment.name
            ));
        }
        out
    }
}

/// Manifest line that links mimalloc into the split executable as the
/// process-wide `malloc`/`free` (MIT licensed, Microsoft). The `override`
/// feature compiles mimalloc's C interface into the executable, which exports
/// `malloc`, `free`, `calloc`, `realloc`, `posix_memalign`, ... to every shared
/// object in the process. That is the only arrangement that is consistent for
/// a dylib-split bundle: each segment dylib carries its own copy of the Rust
/// allocator shim, so a `#[global_allocator]` defined in one image would let
/// a `Box` allocated in a segment be freed by another image's allocator.
/// Overriding libc's `malloc` makes every image, `libstd`, and C code such as
/// Skia and HarfBuzz allocate from the same heap.
pub const MIMALLOC_DEPENDENCY: &str =
    "libmimalloc-sys = { version = \"=0.1.49\", features = [\"override\", \"v2\"] }\n";

/// mimalloc is C code compiled by its build script with the package's
/// `opt-level`; at the dev profile's `opt-level = 0` it is built `-O0` and is
/// no faster than glibc, so the debug profile pins it to `-O3`.
pub const MIMALLOC_PROFILE: &str = "\n[profile.dev.package.libmimalloc-sys]\nopt-level = 3\n";

/// The profile table that keeps mimalloc optimized in debug builds, or nothing.
pub fn allocator_profile(mimalloc: bool) -> &'static str {
    if mimalloc { MIMALLOC_PROFILE } else { "" }
}

/// The dependency line for the split executable's `Cargo.toml`, or nothing.
pub fn allocator_dependency(mimalloc: bool) -> &'static str {
    if mimalloc { MIMALLOC_DEPENDENCY } else { "" }
}

/// Top of the split executable's `main.rs` when mimalloc is linked: keeps
/// mimalloc's object code and defines [`MIMALLOC_TUNE_FN`].
///
/// The tuning makes mimalloc return freed memory to the OS at once instead of
/// after its default delay (10 ms for segments, 10 x 10 ms for arena spans),
/// and purge a worker thread's pages when the thread exits. In the Code-OSS
/// boot freed spans otherwise stay resident long enough to set the peak:
/// 6 interleaved pairs measured peak rss_anon 749.0 -> 717.5 MiB (median,
/// every pair lower) for about 1 s of extra system time per 200 s run.
/// Option ids are those of mimalloc v2 (`mimalloc.h` in libmimalloc-sys
/// =0.1.49, `features = ["v2"]`): `mi_option_abandoned_page_purge` = 12,
/// `mi_option_purge_delay` = 15. An explicit `MIMALLOC_*` environment
/// variable still wins, so the defaults can be compared at runtime.
///
/// On Linux it also turns transparent huge pages off for the process unless
/// `MIMALLOC_ALLOW_THP` is set: `mi_option_allow_thp` = 37 stops mimalloc's
/// `madvise(MADV_HUGEPAGE)` on new spans, and `prctl(PR_SET_THP_DISABLE = 41)`
/// sets the mm-wide flag that the kernel checks at fault time, so the arena
/// mimalloc mapped before `main` gets no huge pages either. With THP, whether
/// the arena got 2 MiB pages depended on free physical memory, so the Code-OSS
/// peak rss_anon was bimodal (~490 / ~580 MiB); with it off, 4 boots measured
/// 483.6..489.9 MiB (mean 485.7, sd 2.9) with AnonHugePages 0.
pub const MIMALLOC_MAIN_PRELUDE: &str = "use libmimalloc_sys as _;
unsafe extern \"C\" {
    fn mi_option_set(option: i32, value: std::ffi::c_long);
    #[cfg(target_os = \"linux\")]
    fn prctl(option: i32, ...) -> i32;
}
fn w3cos_tune_allocator() {
    for (option, var, value) in [(15, \"MIMALLOC_PURGE_DELAY\", 0), (12, \"MIMALLOC_ABANDONED_PAGE_PURGE\", 1)] {
        if std::env::var_os(var).is_none() {
            unsafe { mi_option_set(option, value) };
        }
    }
    #[cfg(target_os = \"linux\")]
    if std::env::var_os(\"MIMALLOC_ALLOW_THP\").is_none() {
        // mimalloc's allow_thp = 37 stops new madvise(MADV_HUGEPAGE); PR_SET_THP_DISABLE = 41
        // also stops huge pages in the arena that is already mapped.
        unsafe {
            mi_option_set(37, 0);
            let one: std::ffi::c_ulong = 1;
            let zero: std::ffi::c_ulong = 0;
            let _ = prctl(41, one, zero, zero, zero);
        }
    }
}
";

/// Name of the function [`MIMALLOC_MAIN_PRELUDE`] defines; `main` calls it first.
pub const MIMALLOC_TUNE_FN: &str = "w3cos_tune_allocator";

/// The prelude for the top of the split executable's `main.rs`, or nothing.
pub fn allocator_main_prelude(mimalloc: bool) -> &'static str {
    if mimalloc { MIMALLOC_MAIN_PRELUDE } else { "" }
}

/// The first statement of the split executable's `main`, or nothing.
pub fn allocator_main_init(mimalloc: bool) -> &'static str {
    if mimalloc {
        "w3cos_tune_allocator(); "
    } else {
        ""
    }
}

/// Relative path, inside the generated workspace, of the rustc wrapper that
/// enables relaxable GOT relocations for this repository's crates.
pub const RELAX_WRAPPER_PATH: &str = ".cargo/w3cos-rustc-relax.sh";

/// `cfg` the generated `.cargo/config.toml` passes to every crate when the
/// relax wrapper is installed. The wrapper changes rustc arguments behind
/// cargo's back, so this marker is what makes cargo's fingerprints differ
/// between relaxed and plain builds sharing one target directory.
pub const RELAX_MARKER_CFG: &str = "w3cos_relax_elf_relocations";

/// Second marker `cfg`, for the `-Bsymbolic-functions` link argument the
/// wrapper adds to this repository's dylibs (link-only, so without its own
/// marker a target dir built before it would never relink).
pub const BSYMBOLIC_MARKER_CFG: &str = "w3cos_bsymbolic_functions";

/// Whether the split workspace generated on this host gets the relax wrapper:
/// x86-64 ELF only, which is where rustc emits plain `R_X86_64_GOTPCREL`.
pub const RELAX_SUPPORTED: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));

/// Marker `cfg` for static-executable builds (see [`relax_cargo_config`]).
pub const STATIC_EXE_MARKER_CFG: &str = "w3cos_static_exe";

/// Whether `split_workspace --static-exe` is available on this host: x86-64
/// ELF with GNU `crtbeginS.o`, LLD, and libgcc's unwinder.
///
/// A static split links the segments as rlibs into one non-PIE executable
/// instead of one dylib each. Pointers in vtables, panic `Location`s and
/// other constant tables are then final at link time: the dynamic loader has
/// nothing to relocate, so those pages stay clean file-backed memory instead
/// of copy-on-write anonymous memory in every process (in the Code-OSS debug
/// bundle ~38 MiB of `.data.rel.ro`/`.got` that was dirty after loading 311
/// dylibs). The debug `.text` is over 4 GiB, more than the small code model
/// reaches, so the generated crates use `-Ccode-model=large` (LLVM places
/// their code in `.ltext`, which LLD puts before everything else) while
/// `std` and the dependencies keep the small PIC model in the 2 GiB that
/// follows; cross-crate calls from small PIC code go through the GOT, so
/// they reach `.ltext` too. Two link details follow from that layout: GCC's
/// non-PIE `crtbegin.o` addresses `.tm_clone_table` with 32-bit absolute
/// relocations, so the PIC `crtbeginS.o` is linked instead (`-B`), and the
/// `.eh_frame_hdr` table gets 64-bit entries, which libgcc only scans
/// linearly, so the executable exports its own `_Unwind_Find_FDE`
/// ([`STATIC_EXE_UNWIND_SOURCE`]).
pub const STATIC_EXE_SUPPORTED: bool = RELAX_SUPPORTED;

/// Source of the `_Unwind_Find_FDE` lookup the static executable carries.
pub const STATIC_EXE_UNWIND_SOURCE: &str = include_str!("split_static_exe_unwind.rs");

/// Module for the top of a static split executable's `main.rs`, or nothing:
/// [`STATIC_EXE_UNWIND_SOURCE`] plus the exported `_Unwind_Find_FDE`, which
/// libgcc's unwinder calls through its PLT and so binds to this definition.
pub fn static_exe_main_prelude(static_exe: bool) -> String {
    if !static_exe {
        return String::new();
    }
    format!(
        "mod w3cos_unwind_find_fde {{\n{STATIC_EXE_UNWIND_SOURCE}\n\
         #[unsafe(no_mangle)]\n\
         pub unsafe extern \"C\" fn _Unwind_Find_FDE(pc: *mut c_void, bases: *mut Bases) -> *const u8 {{\n    \
         unsafe {{ find_fde(pc, bases) }}\n\
         }}\n}}\n"
    )
}

/// `.cargo/config.toml` for a split workspace that builds this repository's
/// crates with relaxable GOT relocations (see [`relax_rustc_wrapper`]).
///
/// With `static_exe` the flags also carry [`STATIC_EXE_MARKER_CFG`], so a
/// target directory never mixes static-executable and dylib artifacts.
pub fn relax_cargo_config(static_exe: bool) -> String {
    let static_marker = if static_exe {
        format!(", \"--cfg\", \"{STATIC_EXE_MARKER_CFG}\"")
    } else {
        String::new()
    };
    format!(
        "# Generated by split_workspace: see w3cos_compiler::split_profile::relax_rustc_wrapper.\n\
         [build]\n\
         rustc-wrapper = \"{RELAX_WRAPPER_PATH}\"\n\
         rustflags = [\"--cfg\", \"{RELAX_MARKER_CFG}\", \"--cfg\", \"{BSYMBOLIC_MARKER_CFG}\"{static_marker}]\n"
    )
}

/// POSIX `sh` rustc wrapper for a split workspace.
///
/// rustc 1.99's `x86_64-unknown-linux-gnu` target leaves
/// `relax_elf_relocations` off (rust-lang/rust#106511 turned it on and was
/// reverted), so objects carry plain `R_X86_64_GOTPCREL` and LLD keeps a GOT
/// slot for every reference to a function in the same dylib. In the Code-OSS
/// split bundle that is ~28 MiB of `.got` that the dynamic loader dirties in
/// every process. `-Zrelax-elf-relocations=yes` emits `GOTPCRELX` instead,
/// which LLD rewrites to direct `lea`/`call`.
///
/// The flag is unstable, so the wrapper sets `RUSTC_BOOTSTRAP=1` for exactly
/// the rustc invocations that compile this repository's crates: the generated
/// workspace's members (relative source paths), crates under `repo` or `out`,
/// and none of their build scripts. Registry dependencies, build scripts, and
/// the build-script feature probes of crates such as `anyhow`, `thiserror`
/// and `proc-macro2` (which call `$RUSTC_WRAPPER` themselves) see a plain
/// stable rustc, so they do not switch to nightly-only code.
///
/// When such a crate is linked as a `dylib` (the split segments and
/// `w3cos_base`), the wrapper also passes `-Wl,-Bsymbolic-functions` (stable):
/// a call or address load of a function the dylib defines then binds to that
/// definition at link time, so LLD relaxes it as well and drops its
/// `R_X86_64_GLOB_DAT` GOT slot (~7.5 MiB in the Code-OSS bundle). Data
/// symbols keep default binding, so statics, vtables and thread locals still
/// have one address process-wide. The cost is that a function instantiated in
/// several dylibs (generic or inline code) may have a different address in
/// each; Rust never promised unique function addresses, and the only
/// `fn_addr_eq` users in this repository (`node_host::register_extension`,
/// `Document::set_normal_line_height_provider`) are idempotency checks on
/// non-generic functions. The allocator shim every dylib carries ends in the
/// process-wide `malloc`, so binding it locally changes nothing.
///
/// With `static_exe` (see [`STATIC_EXE_SUPPORTED`]) the generated workspace's
/// own crates (relative source paths or sources under `out`: the segments and
/// the executable) are instead compiled with `-Ccode-model=large
/// -Crelocation-model=static` on stable rustc, and the executable is linked
/// non-PIE with the PIC `crtbeginS.o`/`crtendS.o` and an exported
/// `_Unwind_Find_FDE`; this repository's other crates keep the relaxed GOT
/// relocations above.
///
/// Panics if a path contains a `'`, which the script cannot quote.
pub fn relax_rustc_wrapper(repo: &Path, out: &Path, static_exe: bool) -> String {
    let quote = |path: &Path| {
        let text = path.to_string_lossy().trim_end_matches('/').to_string();
        assert!(!text.contains('\''), "unquotable path {text}");
        text
    };
    let (repo, out) = (quote(repo), quote(out));
    let static_exe = if static_exe { "1" } else { "" };
    format!(
        r#"#!/bin/sh
# Generated by split_workspace (w3cos_compiler::split_profile::relax_rustc_wrapper).
# Adds -Zrelax-elf-relocations=yes (with RUSTC_BOOTSTRAP=1) only when rustc
# compiles a crate of this repository; everything else runs stable rustc as is.
# With static_exe the workspace's own crates instead build for one non-PIE
# executable (large code model, static relocation model).
static_exe={static_exe}
rustc="$1"
shift
prev=
name=
src=
dylib=
bin=
for arg in "$@"; do
    case "$prev" in
        --crate-name) name="$arg" ;;
        --crate-type) [ "$arg" = dylib ] && dylib=1; [ "$arg" = bin ] && bin=1 ;;
    esac
    case "$arg" in --crate-type=dylib) dylib=1 ;; --crate-type=bin) bin=1 ;; esac
    case "$arg" in *.rs) src="$arg" ;; esac
    prev="$arg"
done
case "$name" in '' | ___ | build_script_*) exec "$rustc" "$@" ;; esac
member=1
case "$src" in
    '') exec "$rustc" "$@" ;;
    /*)
        case "$src" in
            '{out}'/*) ;;
            '{repo}'/*) member= ;;
            *) exec "$rustc" "$@" ;;
        esac
        ;;
esac
if [ -n "$static_exe" ] && [ -n "$member" ]; then
    if [ -n "$bin" ]; then
        crt='{out}/.cargo/w3cos-crt'
        mkdir -p "$crt" || exit 1
        for f in crtbegin crtend; do
            cp "$("${{CC:-cc}}" -print-file-name="${{f}}S.o")" "$crt/$f.o" || exit 1
        done
        exec "$rustc" "$@" -Ccode-model=large -Crelocation-model=static "-Clink-arg=-B$crt/" -Clink-arg=-Wl,--export-dynamic-symbol=_Unwind_Find_FDE
    fi
    exec "$rustc" "$@" -Ccode-model=large -Crelocation-model=static
fi
if [ -n "$dylib" ]; then
    RUSTC_BOOTSTRAP=1 exec "$rustc" "$@" -Zrelax-elf-relocations=yes -Clink-arg=-Wl,-Bsymbolic-functions
fi
RUSTC_BOOTSTRAP=1 exec "$rustc" "$@" -Zrelax-elf-relocations=yes
"#
    )
}

#[cfg(test)]
#[path = "split_static_exe_unwind.rs"]
mod static_exe_unwind;

#[cfg(test)]
mod tests {
    #[test]
    fn mimalloc_is_opt_in_and_overrides_libc() {
        assert_eq!(allocator_dependency(false), "");
        assert_eq!(allocator_main_prelude(false), "");
        assert_eq!(allocator_profile(false), "");
        assert!(allocator_profile(true).contains("libmimalloc-sys"));
        assert!(allocator_profile(true).contains("opt-level = 3"));
        let dep = allocator_dependency(true);
        assert!(dep.starts_with("libmimalloc-sys = "));
        assert!(dep.contains("\"override\""), "must export malloc/free");
        assert!(dep.contains("=0.1.49"), "version is pinned");
        assert!(dep.ends_with('\n'));
        let prelude = allocator_main_prelude(true);
        assert!(prelude.starts_with("use libmimalloc_sys as _;\n"));
        assert_eq!(allocator_main_init(false), "");
        assert_eq!(allocator_main_init(true), format!("{MIMALLOC_TUNE_FN}(); "));
        assert!(prelude.contains(&format!("fn {MIMALLOC_TUNE_FN}()")));
    }

    #[test]
    fn mimalloc_tuning_purges_promptly_and_yields_to_env() {
        let prelude = allocator_main_prelude(true);
        // mimalloc v2 option ids: abandoned_page_purge = 12, purge_delay = 15.
        assert!(prelude.contains("(15, \"MIMALLOC_PURGE_DELAY\", 0)"));
        assert!(prelude.contains("(12, \"MIMALLOC_ABANDONED_PAGE_PURGE\", 1)"));
        assert!(prelude.contains("std::env::var_os(var).is_none()"));
        assert!(
            MIMALLOC_DEPENDENCY.contains("\"v2\""),
            "option ids are v2's"
        );
    }

    #[test]
    fn mimalloc_tuning_disables_thp_on_linux_unless_env_overrides() {
        let prelude = allocator_main_prelude(true);
        // mimalloc v2 option id: allow_thp = 37; prctl option PR_SET_THP_DISABLE = 41.
        assert!(prelude.contains("#[cfg(target_os = \"linux\")]"));
        assert!(prelude.contains("std::env::var_os(\"MIMALLOC_ALLOW_THP\").is_none()"));
        assert!(prelude.contains("mi_option_set(37, 0)"));
        assert!(prelude.contains("prctl(41, one, zero, zero, zero)"));
        assert!(prelude.contains("fn prctl(option: i32, ...) -> i32;"));
    }

    use super::*;
    use std::path::PathBuf;

    fn bundle() -> SplitBundle {
        let segment = |name: &str, modules: &[(&str, &str)]| SplitSegment {
            name: name.into(),
            deps: Vec::new(),
            code: String::new(),
            modules: modules.iter().map(|(ns, _)| ns.to_string()).collect(),
            module_paths: modules.iter().map(|(_, p)| PathBuf::from(p)).collect(),
        };
        SplitBundle {
            segments: vec![
                segment(
                    "w3cos_seg_0",
                    &[
                        ("m0", "/src/out/vs/base/a.js"),
                        ("m1", "/src/out/vs/base/b.js"),
                    ],
                ),
                segment("w3cos_seg_1", &[("m2", "/src/out/vs/editor/c.js")]),
                segment("w3cos_seg_2", &[("m3", "/src/out/vs/editor/ba.js")]),
            ],
            root: String::new(),
        }
    }

    #[test]
    fn parse_ignores_comments_blanks_and_dot_prefix() {
        let hot =
            HotModules::parse("# header\n./out/vs/base/a.js  # inline\n\n out/vs/editor/c.js \n");
        assert_eq!(hot.entries(), ["out/vs/base/a.js", "out/vs/editor/c.js"]);
        assert_eq!(HotModules::parse(&hot.to_text()), hot);
    }

    #[test]
    fn matching_is_by_whole_trailing_components() {
        let hot = HotModules::parse("vs/base/a.js\n");
        assert!(hot.matches(Path::new("/src/out/vs/base/a.js")));
        assert!(hot.matches(Path::new("/other/checkout/out/vs/base/a.js")));
        assert!(hot.matches(Path::new("vs/base/a.js")));
        assert!(!hot.matches(Path::new("/src/out/vs/base/ba.js")));
        assert!(!hot.matches(Path::new("/src/out/xvs/base/a.js")));
        assert!(!HotModules::default().matches(Path::new("/src/out/vs/base/a.js")));
    }

    #[test]
    fn overrides_cover_exactly_the_segments_with_hot_modules() {
        let bundle = bundle();
        let hot = HotModules::parse("out/vs/base/b.js\nout/vs/editor/c.js\n");
        let toml = bundle.profile_overrides(&hot, "dev", 1);
        assert_eq!(
            toml,
            "\n[profile.dev.package.w3cos_seg_0]\nopt-level = 1\n\n[profile.dev.package.w3cos_seg_1]\nopt-level = 1\n"
        );
        assert!(
            bundle
                .profile_overrides(&HotModules::default(), "dev", 1)
                .is_empty()
        );
    }

    #[test]
    fn segment_profiles_cover_every_segment() {
        let segment = |name: &str, modules: &[(&str, &str)]| SplitSegment {
            name: name.into(),
            deps: Vec::new(),
            code: String::new(),
            modules: modules.iter().map(|(ns, _)| ns.to_string()).collect(),
            module_paths: modules.iter().map(|(_, path)| path.into()).collect(),
        };
        let split = SplitBundle {
            root: String::new(),
            segments: vec![
                segment("w3cos_seg_0", &[("m0", "/app/out/vs/a.js")]),
                segment("w3cos_seg_1", &[("m1", "/app/out/vs/hot.js")]),
            ],
        };
        let hot = HotModules::parse("out/vs/hot.js\n");
        assert_eq!(
            split.segment_profiles(&hot, "dev", 1, Some("s")),
            concat!(
                "\n[profile.dev.package.w3cos_seg_0]\nopt-level = \"s\"\n",
                "debug-assertions = false\noverflow-checks = true\n",
                "\n[profile.dev.package.w3cos_seg_1]\nopt-level = 1\n",
                "debug-assertions = false\noverflow-checks = true\n",
            )
        );
        assert_eq!(
            split.segment_profiles(&HotModules::default(), "dev", 1, None),
            concat!(
                "\n[profile.dev.package.w3cos_seg_0]\n",
                "debug-assertions = false\noverflow-checks = true\n",
                "\n[profile.dev.package.w3cos_seg_1]\n",
                "debug-assertions = false\noverflow-checks = true\n",
            )
        );
    }

    #[test]
    fn the_list_is_stable_when_segment_numbers_change() {
        let mut regenerated = bundle();
        regenerated.segments.reverse();
        for (index, segment) in regenerated.segments.iter_mut().enumerate() {
            segment.name = format!("w3cos_seg_{index}");
        }
        let hot = HotModules::parse("out/vs/editor/c.js\n");
        let names = |bundle: &SplitBundle| -> Vec<String> {
            bundle
                .hot_segments(&hot)
                .map(|s| s.modules.join(","))
                .collect()
        };
        assert_eq!(names(&bundle()), names(&regenerated));
        assert!(
            regenerated
                .profile_overrides(&hot, "dev", 1)
                .contains("w3cos_seg_1]")
        );
    }

    #[test]
    fn stacks_are_charged_to_the_innermost_generated_module() {
        let bundle = bundle();
        let stacks = "\
libc.so+1f;w3cos_seg_1::m2::m2_f;w3cos_seg_0::m0::m0_g\n\
w3cos_seg_1::m2::m2_h\n\
<w3cos_seg_1::m2::M2FooFrame>::run;w3cos_seg_0::m1::x\n\
w3cos_seg_0::m0::m0_g\n\
libw3cos_base.so+10;libc.so+2\n\
w3cos_seg_9::m77::unknown_module\n";
        // m2 x3, m0 x1, nothing for the unknown or generated-free stacks.
        let top = HotModules::from_symbolized_stacks(stacks, &bundle, 0.5);
        assert_eq!(top.entries(), ["/src/out/vs/editor/c.js"]);
        let all = HotModules::from_symbolized_stacks(stacks, &bundle, 1.0);
        assert_eq!(
            all.entries(),
            ["/src/out/vs/base/a.js", "/src/out/vs/editor/c.js"]
        );
        assert!(HotModules::from_symbolized_stacks(stacks, &bundle, 0.0).is_empty());
        // The round trip drives the same segments.
        let segments: Vec<&str> = bundle.hot_segments(&top).map(|s| s.name.as_str()).collect();
        assert_eq!(segments, ["w3cos_seg_1"]);
    }

    #[test]
    fn generated_namespace_needs_a_module_frame() {
        assert_eq!(generated_namespace("w3cos_seg_6::m189::f"), Some("m189"));
        assert_eq!(
            generated_namespace("<w3cos_seg_6::m2::Frame>::run"),
            Some("m2")
        );
        assert_eq!(generated_namespace("libw3cos_seg_6.so+5a"), None);
        assert_eq!(generated_namespace("w3cos_seg_6::mx::f"), None);
        assert_eq!(generated_namespace("w3cos_seg_6::m::f"), None);
        assert_eq!(generated_namespace("w3cos_core::m1::f"), None);
    }

    #[test]
    fn relax_config_installs_wrapper_and_marker() {
        let config = relax_cargo_config(false);
        assert!(config.contains("[build]\n"));
        assert!(config.contains(&format!("rustc-wrapper = \"{RELAX_WRAPPER_PATH}\"")));
        assert!(config.contains(&format!("\"--cfg\", \"{RELAX_MARKER_CFG}\"")));
        assert!(config.contains(&format!("\"--cfg\", \"{BSYMBOLIC_MARKER_CFG}\"")));
        assert!(!config.contains("RUSTC_BOOTSTRAP"), "never global");
        assert!(!config.contains(STATIC_EXE_MARKER_CFG));
        let config = relax_cargo_config(true);
        assert!(config.contains(&format!("\"--cfg\", \"{RELAX_MARKER_CFG}\"")));
        assert!(config.contains(&format!("\"--cfg\", \"{STATIC_EXE_MARKER_CFG}\"]")));
    }

    #[cfg(unix)]
    #[test]
    fn relax_wrapper_only_touches_this_repository() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("rustc");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho \"bootstrap=${RUSTC_BOOTSTRAP:-} $*\"\n",
        )
        .unwrap();
        let wrapper = dir.path().join("w.sh");
        std::fs::write(
            &wrapper,
            relax_rustc_wrapper(Path::new("/repo/w3cos/"), Path::new("/split out"), false),
        )
        .unwrap();
        for path in [&fake, &wrapper] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |args: &[&str]| {
            let output = std::process::Command::new(&wrapper)
                .arg(&fake)
                .args(args)
                .env_remove("RUSTC_BOOTSTRAP")
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        };
        let relaxed = |out: &str| {
            out.starts_with("bootstrap=1 ")
                && out.trim_end().ends_with("-Zrelax-elf-relocations=yes")
        };
        // Workspace members (relative paths) and crates of this repository.
        for args in [
            &[
                "--crate-name",
                "w3cos_seg_0",
                "--edition=2024",
                "segments/w3cos_seg_0/src/lib.rs",
            ][..],
            &[
                "--crate-name",
                "w3cos_core",
                "/repo/w3cos/crates/w3cos-core/src/lib.rs",
            ],
            &["--crate-name", "w3cos_split_app", "/split out/src/main.rs"],
        ] {
            let out = run(args);
            assert!(relaxed(&out), "{args:?} -> {out}");
        }
        // This repository's dylibs also bind their own functions locally;
        // rlibs and binaries do not get the link argument.
        let symbolic = |out: &str| {
            out.starts_with("bootstrap=1 ")
                && out
                    .trim_end()
                    .ends_with("-Zrelax-elf-relocations=yes -Clink-arg=-Wl,-Bsymbolic-functions")
        };
        for args in [
            &[
                "--crate-name",
                "w3cos_seg_7",
                "--crate-type",
                "dylib",
                "segments/w3cos_seg_7/src/lib.rs",
            ][..],
            &[
                "--crate-name",
                "w3cos_base",
                "--crate-type=dylib",
                "/split out/segments/w3cos_base/src/lib.rs",
            ],
        ] {
            let out = run(args);
            assert!(symbolic(&out), "{args:?} -> {out}");
        }
        for args in [
            &[
                "--crate-name",
                "w3cos_core",
                "--crate-type",
                "lib",
                "/repo/w3cos/crates/w3cos-core/src/lib.rs",
            ][..],
            &[
                "--crate-name",
                "w3cos_split_app",
                "--crate-type",
                "bin",
                "src/main.rs",
            ],
        ] {
            let out = run(args);
            assert!(
                relaxed(&out) && !out.contains("Bsymbolic"),
                "{args:?} -> {out}"
            );
        }
        let out = run(&[
            "--crate-name",
            "some_dylib",
            "--crate-type",
            "dylib",
            "/home/u/.cargo/registry/src/x/some-dylib-1.0.0/src/lib.rs",
        ]);
        assert!(
            out.starts_with("bootstrap= ") && !out.contains("-Z") && !out.contains("Bsymbolic"),
            "{out}"
        );
        // Registry crates, their feature probes, build scripts and cargo's
        // own queries stay on plain stable rustc.
        for args in [
            &[
                "--crate-name",
                "anyhow",
                "/home/u/.cargo/registry/src/x/anyhow-1.0.105/src/lib.rs",
            ][..],
            &[
                "--crate-name",
                "anyhow",
                "/home/u/.cargo/registry/src/x/anyhow-1.0.105/build/probe.rs",
            ],
            &[
                "--crate-name",
                "build_script_build",
                "/repo/w3cos/crates/w3cos-runtime/build.rs",
            ],
            &[
                "--crate-name",
                "w3cos_corex",
                "/repo/w3cos-other/src/lib.rs",
            ],
            &["-", "--crate-name", "___", "--print=file-names"],
            &["-vV"],
        ] {
            let out = run(args);
            assert!(out.starts_with("bootstrap= "), "{args:?} -> {out}");
            assert!(!out.contains("-Zrelax"), "{args:?} -> {out}");
        }
    }

    #[test]
    #[should_panic(expected = "unquotable")]
    fn relax_wrapper_rejects_unquotable_paths() {
        relax_rustc_wrapper(Path::new("/it's"), Path::new("/out"), false);
    }

    #[cfg(unix)]
    #[test]
    fn static_exe_wrapper_builds_members_for_one_non_pie_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("split out");
        std::fs::create_dir_all(&out).unwrap();
        let fake = dir.path().join("rustc");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho \"bootstrap=${RUSTC_BOOTSTRAP:-} $*\"\n",
        )
        .unwrap();
        let cc = dir.path().join("cc");
        std::fs::write(
            &cc,
            format!(
                "#!/bin/sh\ncase \"$1\" in -print-file-name=*) echo \"{}/${{1#-print-file-name=}}\" ;; esac\n",
                dir.path().display()
            ),
        )
        .unwrap();
        std::fs::write(dir.path().join("crtbeginS.o"), "begin").unwrap();
        std::fs::write(dir.path().join("crtendS.o"), "end").unwrap();
        let wrapper = dir.path().join("w.sh");
        std::fs::write(
            &wrapper,
            relax_rustc_wrapper(Path::new("/repo/w3cos/"), &out, true),
        )
        .unwrap();
        for path in [&fake, &cc, &wrapper] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |args: &[&str]| {
            let output = std::process::Command::new(&wrapper)
                .arg(&fake)
                .args(args)
                .env_remove("RUSTC_BOOTSTRAP")
                .env("CC", &cc)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let segment_args = [
            "--crate-name",
            "w3cos_seg_7",
            "--crate-type",
            "lib",
            "segments/w3cos_seg_7/src/lib.rs",
        ];
        let seg_source = format!("{}/segments/w3cos_seg_0/src/lib.rs", out.display());
        for args in [
            &segment_args[..],
            &["--crate-name", "w3cos_seg_0", &seg_source],
        ] {
            let out = run(args);
            assert!(out.starts_with("bootstrap= "), "{args:?} -> {out}");
            assert!(
                out.trim_end()
                    .ends_with("-Ccode-model=large -Crelocation-model=static"),
                "{args:?} -> {out}"
            );
            assert!(!out.contains("-Z") && !out.contains("link-arg"), "{out}");
        }
        let app = run(&[
            "--crate-name",
            "w3cos_split_app",
            "--crate-type",
            "bin",
            "src/main.rs",
        ]);
        let crt = out.join(".cargo/w3cos-crt");
        assert!(
            app.contains(&format!(
                "-Ccode-model=large -Crelocation-model=static -Clink-arg=-B{}/ ",
                crt.display()
            )),
            "{app}"
        );
        assert!(
            app.trim_end()
                .ends_with("-Clink-arg=-Wl,--export-dynamic-symbol=_Unwind_Find_FDE"),
            "{app}"
        );
        assert_eq!(
            std::fs::read_to_string(crt.join("crtbegin.o")).unwrap(),
            "begin"
        );
        assert_eq!(
            std::fs::read_to_string(crt.join("crtend.o")).unwrap(),
            "end"
        );
        // This repository's crates stay small-model PIC with relaxed GOT
        // relocations; registry crates and build scripts stay untouched.
        let core = run(&[
            "--crate-name",
            "w3cos_core",
            "/repo/w3cos/crates/w3cos-core/src/lib.rs",
        ]);
        assert!(
            core.starts_with("bootstrap=1 ")
                && core.trim_end().ends_with("-Zrelax-elf-relocations=yes")
                && !core.contains("code-model"),
            "{core}"
        );
        for args in [
            &[
                "--crate-name",
                "anyhow",
                "/home/u/.cargo/registry/src/x/anyhow-1.0.105/src/lib.rs",
            ][..],
            &["--crate-name", "build_script_build", "segments/x/build.rs"],
        ] {
            let out = run(args);
            assert!(
                out.starts_with("bootstrap= ") && !out.contains("code-model"),
                "{args:?} -> {out}"
            );
        }
    }

    #[test]
    fn static_exe_prelude_exports_the_unwind_lookup() {
        assert_eq!(static_exe_main_prelude(false), "");
        let prelude = static_exe_main_prelude(true);
        assert!(prelude.starts_with("mod w3cos_unwind_find_fde {\n"));
        assert!(prelude.contains(STATIC_EXE_UNWIND_SOURCE));
        assert!(prelude.contains(
            "#[unsafe(no_mangle)]\npub unsafe extern \"C\" fn _Unwind_Find_FDE(pc: *mut c_void, bases: *mut Bases) -> *const u8 {"
        ));
        assert!(prelude.trim_end().ends_with("}\n}"));
    }

    /// Builds `.eh_frame_hdr` + CIEs + FDEs in memory the way LLD and LLVM
    /// lay them out for the static executable.
    struct FakeFrames {
        bytes: Vec<u8>,
    }

    impl FakeFrames {
        const HDR: usize = 0;
        const CIE_ZR: usize = 256;
        const CIE_ZPLR: usize = 320;
        const CIE_EH: usize = 384;
        const FDES: [usize; 4] = [448, 512, 576, 640];
        const CODE: u64 = 0x10000;

        fn base(&self) -> u64 {
            self.bytes.as_ptr() as u64
        }

        fn put(&mut self, at: usize, data: &[u8]) {
            self.bytes[at..at + data.len()].copy_from_slice(data);
        }

        fn cie(&mut self, at: usize, augmentation: &[u8], data: &[u8]) {
            let mut body = vec![0, 0, 0, 0, 1];
            body.extend_from_slice(augmentation);
            body.extend_from_slice(&[1, 0x78, 16]);
            body.extend_from_slice(data);
            self.put(at, &(body.len() as u32).to_le_bytes());
            self.put(at + 4, &body);
        }

        fn fde(&mut self, at: usize, cie: usize, begin: u64, range: u64, wide: bool) {
            let field = self.base() + at as u64 + 8;
            let mut body = ((at + 4 - cie) as u32).to_le_bytes().to_vec();
            if wide {
                body.extend_from_slice(&(begin.wrapping_sub(field) as i64).to_le_bytes());
                body.extend_from_slice(&range.to_le_bytes());
            } else {
                body.extend_from_slice(&(begin.wrapping_sub(field) as i32).to_le_bytes());
                body.extend_from_slice(&(range as u32).to_le_bytes());
            }
            body.push(0);
            self.put(at, &(body.len() as u32).to_le_bytes());
            self.put(at + 4, &body);
        }

        fn new(table_enc: u8) -> Self {
            let mut frames = FakeFrames {
                bytes: vec![0; 1024],
            };
            let base = frames.base();
            let code = base + Self::CODE;
            frames.cie(Self::CIE_ZR, b"zR\0", &[1, 0x1c]);
            frames.cie(
                Self::CIE_ZPLR,
                b"zPLR\0",
                &[7, 0x9b, 0, 0, 0, 0, 0x1b, 0x1b],
            );
            frames.cie(Self::CIE_EH, b"eh\0", &[]);
            let starts = [code, code + 0x1000, code + 0x2000, code + 0x3000];
            frames.fde(Self::FDES[0], Self::CIE_ZR, starts[0], 0x100, true);
            frames.fde(Self::FDES[1], Self::CIE_ZR, starts[1], 0x80, true);
            frames.fde(Self::FDES[2], Self::CIE_ZPLR, starts[2], 0x40, false);
            frames.fde(Self::FDES[3], Self::CIE_EH, starts[3], 0x40, true);
            let mut hdr = vec![1, 0x1b, 0x03, table_enc];
            let eh_frame = (Self::CIE_ZR as i64 - 4) as i32;
            hdr.extend_from_slice(&eh_frame.to_le_bytes());
            hdr.extend_from_slice(&4u32.to_le_bytes());
            for (start, fde) in starts.iter().zip(Self::FDES) {
                hdr.extend_from_slice(&((start - base) as i64).to_le_bytes());
                hdr.extend_from_slice(&(fde as i64).to_le_bytes());
            }
            frames.put(Self::HDR, &hdr);
            frames
        }
    }

    #[test]
    fn static_exe_unwind_lookup_reads_64_bit_tables() {
        use static_exe_unwind::{Bases, Table};
        let frames = FakeFrames::new(0x3c);
        let base = frames.base();
        let code = base + FakeFrames::CODE;
        let table = unsafe { Table::from_hdr(base, code, code + 0x4000) }.unwrap();
        assert!(table.covers(code) && !table.covers(code + 0x4000) && !table.covers(code - 1));
        let find = |pc: u64| {
            let mut bases = Bases {
                tbase: std::ptr::dangling_mut(),
                dbase: std::ptr::dangling_mut(),
                func: std::ptr::null_mut(),
            };
            let fde = unsafe { table.find(pc, &mut bases) };
            fde.map(|fde| {
                if !fde.is_null() {
                    assert!(bases.tbase.is_null() && bases.dbase.is_null());
                }
                (fde as u64, bases.func as u64)
            })
        };
        let fde = |i: usize| base + FakeFrames::FDES[i] as u64;
        assert_eq!(find(code), Some((fde(0), code)));
        assert_eq!(find(code + 0xff), Some((fde(0), code)));
        assert_eq!(find(code + 0x100), Some((0, 0)), "gap after FDE 0");
        assert_eq!(find(code + 0x1000 + 0x7f), Some((fde(1), code + 0x1000)));
        assert_eq!(find(code + 0x1080), Some((0, 0)));
        assert_eq!(find(code - 1), Some((0, 0)), "before the first FDE");
        // zPLR CIE with 4-byte pc-relative FDE pointers.
        assert_eq!(find(code + 0x2010), Some((fde(2), code + 0x2000)));
        assert_eq!(find(code + 0x2040), Some((0, 0)));
        // Augmentations this reader does not decode go to libgcc.
        assert_eq!(find(code + 0x3000), None);
    }

    #[test]
    fn static_exe_unwind_lookup_leaves_32_bit_tables_to_libgcc() {
        let frames = FakeFrames::new(0x3b);
        let base = frames.base();
        assert!(unsafe { static_exe_unwind::Table::from_hdr(base, 0, u64::MAX) }.is_none());
        assert!(unsafe { static_exe_unwind::Table::from_hdr(0, 0, u64::MAX) }.is_none());
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn static_exe_unwind_lookup_delegates_outside_the_table() {
        // A PIE test binary has a 32-bit table, so every lookup goes to
        // libgcc's `_Unwind_Find_FDE` and must find this very function.
        #[inline(never)]
        fn here() -> u64 {
            here as *const () as u64
        }
        let pc = here() + 1;
        let mut bases = static_exe_unwind::Bases {
            tbase: std::ptr::null_mut(),
            dbase: std::ptr::null_mut(),
            func: std::ptr::null_mut(),
        };
        let fde = unsafe { static_exe_unwind::find_fde(pc as *mut _, &mut bases) };
        assert!(!fde.is_null());
        assert_eq!(bases.func as u64, pc - 1);
    }
}
