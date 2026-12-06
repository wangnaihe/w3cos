// `_Unwind_Find_FDE` for the static split executable (see
// `split_profile::STATIC_EXE_MAIN_PRELUDE`, which pastes this file into the
// generated `main.rs`; the compiler crate compiles it only for its tests).
//
// The static split executable has more than 2 GiB of `.text`, so LLD writes
// the `.eh_frame_hdr` search table with 64-bit entries
// (`DW_EH_PE_datarel | DW_EH_PE_sdata8`). libgcc's unwinder binary-searches
// only `datarel | sdata4` tables and otherwise scans all of `.eh_frame` for
// every frame it unwinds (~90 ms per panic for 48 MiB of `.eh_frame`). This
// lookup binary-searches the 64-bit table for program counters inside the
// executable and hands every other lookup, and any table it cannot read, to
// the next `_Unwind_Find_FDE` (libgcc's).

use std::ffi::c_void;
use std::sync::OnceLock;

/// libgcc's `struct dwarf_eh_bases`.
#[repr(C)]
pub struct Bases {
    pub tbase: *mut c_void,
    pub dbase: *mut c_void,
    pub func: *mut c_void,
}

/// The executable's `.eh_frame_hdr` search table.
pub struct Table {
    lo: u64,
    hi: u64,
    hdr: u64,
    entries: u64,
    count: u64,
}

const TABLE_ENC_SDATA8: u8 = 0x3c; // DW_EH_PE_datarel | DW_EH_PE_sdata8

unsafe fn read<T: Copy>(at: u64) -> T {
    unsafe { std::ptr::read_unaligned(at as *const T) }
}

unsafe fn uleb(at: &mut u64) -> u64 {
    let (mut value, mut shift) = (0u64, 0u32);
    loop {
        let byte: u8 = unsafe { read(*at) };
        *at += 1;
        if shift < 64 {
            value |= u64::from(byte & 0x7f) << shift;
        }
        shift += 7;
        if byte & 0x80 == 0 {
            return value;
        }
    }
}

unsafe fn sleb(at: &mut u64) -> i64 {
    let (mut value, mut shift) = (0i64, 0u32);
    loop {
        let byte: u8 = unsafe { read(*at) };
        *at += 1;
        if shift < 64 {
            value |= i64::from(byte & 0x7f) << shift;
        }
        shift += 7;
        if byte & 0x80 == 0 {
            if shift < 64 && byte & 0x40 != 0 {
                value |= -1i64 << shift;
            }
            return value;
        }
    }
}

/// Reads one `DW_EH_PE_*` encoded value at `*at` and advances past it.
/// `datarel` is the base for `DW_EH_PE_datarel`. `None` for encodings that
/// `.eh_frame` produced by LLVM does not use (aligned, textrel, funcrel).
unsafe fn encoded(at: &mut u64, encoding: u8, datarel: u64) -> Option<u64> {
    let start = *at;
    let value = unsafe {
        match encoding & 0x0f {
            0x00 | 0x04 => {
                *at += 8;
                read::<u64>(start)
            }
            0x0c => {
                *at += 8;
                read::<i64>(start) as u64
            }
            0x03 => {
                *at += 4;
                u64::from(read::<u32>(start))
            }
            0x0b => {
                *at += 4;
                read::<i32>(start) as i64 as u64
            }
            0x02 => {
                *at += 2;
                u64::from(read::<u16>(start))
            }
            0x0a => {
                *at += 2;
                read::<i16>(start) as i64 as u64
            }
            0x01 => uleb(at),
            0x09 => sleb(at) as u64,
            _ => return None,
        }
    };
    match encoding & 0x70 {
        0x00 => Some(value),
        0x10 => Some(value.wrapping_add(start)),
        0x30 => Some(value.wrapping_add(datarel)),
        _ => None,
    }
}

impl Table {
    /// The table of the `.eh_frame_hdr` at `hdr`, for code in `lo..hi`, or
    /// `None` unless it is a version 1 header with a 64-bit table.
    ///
    /// # Safety
    /// `hdr` must point at a readable `.eh_frame_hdr` whose table and FDEs
    /// stay mapped for as long as the table is used.
    pub unsafe fn from_hdr(hdr: u64, lo: u64, hi: u64) -> Option<Table> {
        unsafe {
            if hdr == 0 || read::<u8>(hdr) != 1 {
                return None;
            }
            let (frame_enc, count_enc, table_enc) = (
                read::<u8>(hdr + 1),
                read::<u8>(hdr + 2),
                read::<u8>(hdr + 3),
            );
            if table_enc != TABLE_ENC_SDATA8 {
                return None;
            }
            let mut at = hdr + 4;
            encoded(&mut at, frame_enc, hdr)?;
            let count = encoded(&mut at, count_enc, hdr)?;
            Some(Table {
                lo,
                hi,
                hdr,
                entries: at,
                count,
            })
        }
    }

    /// The table of the running executable (from its program headers).
    pub fn main_executable() -> Option<Table> {
        unsafe extern "C" {
            fn getauxval(kind: u64) -> u64;
        }
        const AT_PHDR: u64 = 3;
        const AT_PHNUM: u64 = 5;
        const PT_LOAD: u32 = 1;
        const PT_PHDR: u32 = 6;
        const PT_GNU_EH_FRAME: u32 = 0x6474_e550;
        const PF_X: u32 = 1;
        unsafe {
            let (phdr, phnum) = (getauxval(AT_PHDR), getauxval(AT_PHNUM));
            if phdr == 0 {
                return None;
            }
            let header = |i: u64| phdr + i * 56; // sizeof(Elf64_Phdr)
            let bias = (0..phnum)
                .find(|&i| read::<u32>(header(i)) == PT_PHDR)
                .map_or(0, |i| phdr.wrapping_sub(read::<u64>(header(i) + 16)));
            let (mut lo, mut hi, mut hdr) = (u64::MAX, 0u64, 0u64);
            for i in 0..phnum {
                let p = header(i);
                let (kind, flags) = (read::<u32>(p), read::<u32>(p + 4));
                let (vaddr, memsz) = (read::<u64>(p + 16), read::<u64>(p + 40));
                if kind == PT_LOAD && flags & PF_X != 0 {
                    lo = lo.min(bias.wrapping_add(vaddr));
                    hi = hi.max(bias.wrapping_add(vaddr + memsz));
                }
                if kind == PT_GNU_EH_FRAME {
                    hdr = bias.wrapping_add(vaddr);
                }
            }
            Table::from_hdr(hdr, lo, hi)
        }
    }

    /// Whether `pc` lies in the executable code this table describes.
    pub fn covers(&self, pc: u64) -> bool {
        pc >= self.lo && pc < self.hi
    }

    /// The FDE whose range holds `pc` (null when no FDE does), with `bases`
    /// filled in like libgcc does; `None` when the FDE's CIE uses something
    /// this reader does not decode, so the caller should ask libgcc.
    ///
    /// # Safety
    /// `bases` must be writable; the table must still be mapped.
    pub unsafe fn find(&self, pc: u64, bases: *mut Bases) -> Option<*const u8> {
        unsafe {
            let entry = |i: u64, field: u64| {
                (self.hdr as i64).wrapping_add(read::<i64>(self.entries + i * 16 + field)) as u64
            };
            let (mut low, mut high) = (0u64, self.count);
            while low < high {
                let mid = low + (high - low) / 2;
                if entry(mid, 0) <= pc {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            if low == 0 {
                return Some(std::ptr::null());
            }
            let fde = entry(low - 1, 8);
            let mut at = fde;
            let wide = read::<u32>(at) == u32::MAX;
            at += if wide { 12 } else { 4 };
            let cie = if wide {
                let field = at;
                at += 8;
                field.wrapping_sub(read::<u64>(field))
            } else {
                let field = at;
                at += 4;
                field.wrapping_sub(u64::from(read::<u32>(field)))
            };
            let fde_enc = cie_fde_encoding(cie)?;
            let begin = encoded(&mut at, fde_enc, self.hdr)?;
            let range = encoded(&mut at, fde_enc & 0x0f, 0)?;
            if pc >= begin.wrapping_add(range) {
                return Some(std::ptr::null());
            }
            (*bases).tbase = std::ptr::null_mut();
            (*bases).dbase = std::ptr::null_mut();
            (*bases).func = begin as *mut c_void;
            Some(fde as *const u8)
        }
    }
}

/// The FDE pointer encoding ('R' augmentation) of the CIE at `cie`.
unsafe fn cie_fde_encoding(cie: u64) -> Option<u8> {
    unsafe {
        let wide = read::<u32>(cie) == u32::MAX;
        let mut at = cie + if wide { 12 + 8 } else { 4 + 4 };
        let version: u8 = read(at);
        at += 1;
        let augmentation = at;
        while read::<u8>(at) != 0 {
            at += 1;
        }
        at += 1;
        uleb(&mut at); // code alignment
        sleb(&mut at); // data alignment
        if version == 1 {
            at += 1;
        } else {
            uleb(&mut at);
        }
        let mut letter = augmentation;
        if read::<u8>(letter) != b'z' {
            // No augmentation data: absolute 8-byte pointers.
            return if read::<u8>(letter) == 0 {
                Some(0)
            } else {
                None
            };
        }
        uleb(&mut at);
        letter += 1;
        loop {
            match read::<u8>(letter) {
                0 => return Some(0),
                b'R' => return Some(read(at)),
                b'P' => {
                    let encoding: u8 = read(at);
                    at += 1;
                    encoded(&mut at, encoding & 0x7f, 0)?;
                }
                b'L' => at += 1,
                b'S' | b'B' => {}
                _ => return None,
            }
            letter += 1;
        }
    }
}

/// `_Unwind_Find_FDE`: the executable's own 64-bit table when it has one and
/// covers `pc`, libgcc's lookup otherwise.
///
/// # Safety
/// Same contract as libgcc's `_Unwind_Find_FDE`.
pub unsafe fn find_fde(pc: *mut c_void, bases: *mut Bases) -> *const u8 {
    static TABLE: OnceLock<Option<Table>> = OnceLock::new();
    static NEXT: OnceLock<usize> = OnceLock::new();
    if let Some(table) = TABLE.get_or_init(Table::main_executable)
        && table.covers(pc as u64)
        && let Some(fde) = unsafe { table.find(pc as u64, bases) }
    {
        return fde;
    }
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
    }
    const RTLD_NEXT: *mut c_void = -1isize as *mut c_void;
    let next =
        *NEXT.get_or_init(|| unsafe { dlsym(RTLD_NEXT, c"_Unwind_Find_FDE".as_ptr()) as usize });
    if next == 0 {
        return std::ptr::null();
    }
    let next: unsafe extern "C" fn(*mut c_void, *mut Bases) -> *const u8 =
        unsafe { std::mem::transmute(next) };
    unsafe { next(pc, bases) }
}
