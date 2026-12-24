/// An interned string handle. Comparison is O(1) integer equality.
///
/// Tag and attribute names use the static qualified-name table below, the
/// same idea as Blink's generated `HTMLNames` (`QualifiedName` /
/// `AtomicString` tables in `third_party/blink/renderer/core/dom`): the hot
/// path compares an integer id and does not hash. This table is original
/// Rust, not a copy of Blink's generated sources, so no Blink copyright is
/// reproduced. Bytes of interned and raw strings live in a chunked bump
/// arena that never relocates. Lookup of dynamic strings is open-addressed.
#[derive(Clone, Copy, Eq, Hash)]
pub struct Atom(u32);

/// Build-time qualified names. Index is the `Atom` id. Appending names does
/// not renumber `Atom::DIV`, `Atom::ID`, or `Atom::CLASS`.
const QUALIFIED_NAMES: &[&str] = &[
    "",                   // 0
    "#document",          // 1
    "#text",              // 2
    "body",               // 3
    "div",                // 4
    "span",               // 5
    "p",                  // 6
    "button",             // 7
    "input",              // 8
    "a",                  // 9
    "img",                // 10
    "h1",                 // 11
    "h2",                 // 12
    "h3",                 // 13
    "h4",                 // 14
    "h5",                 // 15
    "h6",                 // 16
    "section",            // 17
    "main",               // 18
    "article",            // 19
    "nav",                // 20
    "header",             // 21
    "footer",             // 22
    "aside",              // 23
    "form",               // 24
    "label",              // 25
    "ul",                 // 26
    "ol",                 // 27
    "li",                 // 28
    "em",                 // 29
    "strong",             // 30
    "code",               // 31
    "pre",                // 32
    "table",              // 33
    "tr",                 // 34
    "td",                 // 35
    "th",                 // 36
    "id",                 // 37
    "class",              // 38
    "src",                // 39
    "href",               // 40
    "type",               // 41
    "placeholder",        // 42
    "style",              // 43
    "value",              // 44
    "html",               // 45
    "head",               // 46
    "meta",               // 47
    "link",               // 48
    "script",             // 49
    "title",              // 50
    "br",                 // 51
    "hr",                 // 52
    "canvas",             // 53
    "video",              // 54
    "source",             // 55
    "template",           // 56
    "name",               // 57
    "content",            // 58
    "rel",                // 59
    "alt",                // 60
    "width",              // 61
    "height",             // 62
    "disabled",           // 63
    "checked",            // 64
    "role",               // 65
    "lang",               // 66
    "contenteditable",    // 67
    "#comment",           // 68
    "#cdata-section",     // 69
    "#document-fragment", // 70
];

/// Id of a static tag or attribute name, compared as `u32` with no hash.
pub fn static_qualified_id(name: &str) -> Option<u32> {
    let id = match name {
        "" => 0,
        "#document" => 1,
        "#text" => 2,
        "body" => 3,
        "div" => 4,
        "span" => 5,
        "p" => 6,
        "button" => 7,
        "input" => 8,
        "a" => 9,
        "img" => 10,
        "h1" => 11,
        "h2" => 12,
        "h3" => 13,
        "h4" => 14,
        "h5" => 15,
        "h6" => 16,
        "section" => 17,
        "main" => 18,
        "article" => 19,
        "nav" => 20,
        "header" => 21,
        "footer" => 22,
        "aside" => 23,
        "form" => 24,
        "label" => 25,
        "ul" => 26,
        "ol" => 27,
        "li" => 28,
        "em" => 29,
        "strong" => 30,
        "code" => 31,
        "pre" => 32,
        "table" => 33,
        "tr" => 34,
        "td" => 35,
        "th" => 36,
        "id" => 37,
        "class" => 38,
        "src" => 39,
        "href" => 40,
        "type" => 41,
        "placeholder" => 42,
        "style" => 43,
        "value" => 44,
        "html" => 45,
        "head" => 46,
        "meta" => 47,
        "link" => 48,
        "script" => 49,
        "title" => 50,
        "br" => 51,
        "hr" => 52,
        "canvas" => 53,
        "video" => 54,
        "source" => 55,
        "template" => 56,
        "name" => 57,
        "content" => 58,
        "rel" => 59,
        "alt" => 60,
        "width" => 61,
        "height" => 62,
        "disabled" => 63,
        "checked" => 64,
        "role" => 65,
        "lang" => 66,
        "contenteditable" => 67,
        "#comment" => 68,
        "#cdata-section" => 69,
        "#document-fragment" => 70,
        _ => return None,
    };
    Some(id)
}

impl serde::Serialize for Atom {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for Atom {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Atom::intern(&s))
    }
}

use serde::Deserialize;

impl Atom {
    pub const EMPTY: Self = Self(0);
    /// Pre-interned `"#text"`.
    pub const TEXT: Self = Self(2);
    /// Pre-interned `"div"` (see `InternTable::new`).
    pub const DIV: Self = Self(4);
    /// Pre-interned `"id"`.
    pub const ID: Self = Self(37);
    /// Pre-interned `"class"`.
    pub const CLASS: Self = Self(38);

    pub fn intern(s: &str) -> Self {
        if let Some(id) = static_qualified_id(s) {
            return Self(id);
        }
        INTERN_TABLE.with(|t| Self(t.borrow_mut().intern(s)))
    }

    /// Intern `s` using a hash computed at AOT time. A miss or a mismatched
    /// hash falls back to `hash_str`, so a wrong literal cannot corrupt the table.
    pub fn intern_prehashed(s: &str, hash: u64) -> Self {
        if let Some(id) = static_qualified_id(s) {
            return Self(id);
        }
        INTERN_TABLE.with(|t| Self(t.borrow_mut().intern_prehashed(s, hash)))
    }

    /// Bump the bytes into the arena without inserting a hash slot.
    /// Lookup atomizes; the create loop does not hash unique ids.
    pub fn store_unhashed(s: &str) -> Self {
        INTERN_TABLE.with(|t| Self(t.borrow_mut().store_unhashed(s)))
    }

    pub fn as_str(&self) -> String {
        self.as_static().to_string()
    }

    /// Interned bytes. The arena never relocates or frees a stored string.
    pub fn as_static(self) -> &'static str {
        // Static qualified names sit at fixed ids `0..QUALIFIED_NAMES.len()`
        // and their bytes are `'static` literals, so the common case skips the
        // thread-local table lookup entirely.
        if let Some(name) = QUALIFIED_NAMES.get(self.0 as usize) {
            return name;
        }
        INTERN_TABLE.with(|t| t.borrow().as_static(self.0))
    }

    /// Borrow the interned bytes for the duration of `f`.
    pub fn with_str<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        f(self.as_static())
    }

    pub fn as_u32(self) -> u32 {
        self.0
    }

    pub fn from_u32(id: u32) -> Self {
        Self(id)
    }
}

impl PartialEq for Atom {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl std::fmt::Debug for Atom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Atom({}, {:?})", self.0, self.as_str())
    }
}

impl std::fmt::Display for Atom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

const CHUNK: usize = 8192;
const SLOT_CAP: usize = 8192;
/// Spare chunk boxes so interning unique ids does not malloc on the create path.
const SPARE_CHUNKS: usize = 8;

struct InternTable {
    chunks: Vec<Box<[u8; CHUNK]>>,
    /// Bytes used in the last chunk.
    fill: usize,
    /// Strings longer than a chunk. Each box stays put for the process lifetime.
    wide: Vec<Box<[u8]>>,
    /// `(chunk, offset, len)` per atom id. Chunk indexes with the high bit set
    /// refer to `wide` instead of `chunks`.
    ranges: Vec<(u32, u32, u32)>,
    /// Prebuilt chunk boxes. `push_bytes` pops one instead of allocating.
    spares: Vec<Box<[u8; CHUNK]>>,
    /// Open-addressed ids. `0` is empty; a stored id is `atom + 1`.
    slots: Vec<u32>,
    mask: usize,
    len: usize,
}

fn hash_str(s: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in s.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

impl InternTable {
    fn new() -> Self {
        let mut t = Self {
            chunks: Vec::new(),
            fill: CHUNK,
            wide: Vec::new(),
            ranges: Vec::with_capacity(SLOT_CAP),
            spares: (0..SPARE_CHUNKS).map(|_| Box::new([0; CHUNK])).collect(),
            slots: vec![0; SLOT_CAP],
            mask: SLOT_CAP - 1,
            len: 0,
        };
        // Install the static table at fixed ids. These names are not inserted
        // into the hash slots; `static_qualified_id` resolves them.
        for name in QUALIFIED_NAMES {
            t.push_bytes(name.as_bytes());
        }
        debug_assert_eq!(t.ranges.len(), QUALIFIED_NAMES.len());
        t
    }

    fn intern(&mut self, s: &str) -> u32 {
        self.intern_prehashed(s, hash_str(s))
    }

    fn intern_prehashed(&mut self, s: &str, hash: u64) -> u32 {
        if let Some(id) = self.lookup_hash(hash, s) {
            return id;
        }
        let real = hash_str(s);
        if real != hash
            && let Some(id) = self.lookup_hash(real, s)
        {
            return id;
        }
        if (self.len + 1) * 10 >= self.slots.len() * 7 {
            self.grow();
        }
        let id = self.ranges.len() as u32;
        self.push_bytes(s.as_bytes());
        self.insert_slot(real, id);
        self.len += 1;
        id
    }

    fn store_unhashed(&mut self, s: &str) -> u32 {
        let id = self.ranges.len() as u32;
        self.push_bytes(s.as_bytes());
        id
    }

    fn lookup_hash(&self, hash: u64, s: &str) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let mut index = hash as usize & self.mask;
        for _ in 0..self.slots.len() {
            let slot = self.slots[index];
            if slot == 0 {
                return None;
            }
            let id = slot - 1;
            if self.eq(id, s) {
                return Some(id);
            }
            index = (index + 1) & self.mask;
        }
        None
    }

    fn eq(&self, id: u32, s: &str) -> bool {
        self.as_static(id) == s
    }

    fn as_static(&self, id: u32) -> &'static str {
        let Some(&(chunk, offset, len)) = self.ranges.get(id as usize) else {
            return "";
        };
        if len == 0 {
            return "";
        }
        let ptr = if chunk & 0x8000_0000 != 0 {
            self.wide[(chunk & 0x7fff_ffff) as usize].as_ptr()
        } else {
            self.chunks[chunk as usize].as_ptr()
        };
        // Safety: chunk boxes are never relocated or mutated after the bytes
        // are published. `as_static` is only called once the range exists.
        unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                ptr.add(offset as usize),
                len as usize,
            ))
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        if bytes.len() > CHUNK {
            let mut wide = vec![0u8; bytes.len()].into_boxed_slice();
            wide.copy_from_slice(bytes);
            let len = wide.len() as u32;
            self.wide.push(wide);
            let chunk = (self.wide.len() - 1) as u32;
            self.ranges.push((0x8000_0000 | chunk, 0, len));
            return;
        }
        if self.chunks.is_empty() || self.fill + bytes.len() > CHUNK {
            let chunk = self.spares.pop().unwrap_or_else(|| Box::new([0; CHUNK]));
            self.chunks.push(chunk);
            self.fill = 0;
        }
        let chunk_index = self.chunks.len() - 1;
        let start = self.fill;
        self.chunks[chunk_index][start..start + bytes.len()].copy_from_slice(bytes);
        self.ranges
            .push((chunk_index as u32, start as u32, bytes.len() as u32));
        self.fill += bytes.len();
    }

    fn insert_slot(&mut self, hash: u64, id: u32) {
        let mut index = hash as usize & self.mask;
        loop {
            if self.slots[index] == 0 {
                self.slots[index] = id + 1;
                return;
            }
            index = (index + 1) & self.mask;
        }
    }

    fn grow(&mut self) {
        let old = std::mem::take(&mut self.slots);
        let next = (old.len() * 2).max(SLOT_CAP);
        self.slots = vec![0; next];
        self.mask = next - 1;
        // Reinsert only ids that already occupy a hash slot. Static names and
        // `store_unhashed` bytes stay out of the table, so a later `intern`
        // of the same text does not alias a raw id.
        for slot in old {
            if slot == 0 {
                continue;
            }
            let id = slot - 1;
            let text = self.as_static(id);
            self.insert_slot(hash_str(text), id);
        }
    }
}

thread_local! {
    static INTERN_TABLE: std::cell::RefCell<InternTable> = std::cell::RefCell::new(InternTable::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_same_string_returns_same_id() {
        let a = Atom::intern("div");
        let b = Atom::intern("div");
        assert_eq!(a, b);
        assert_eq!(a.0, b.0);
    }

    #[test]
    fn different_strings_different_ids() {
        let a = Atom::intern("div");
        let b = Atom::intern("span");
        assert_ne!(a, b);
    }

    #[test]
    fn as_str_roundtrip() {
        let a = Atom::intern("custom-element");
        assert_eq!(a.as_str(), "custom-element");
    }

    #[test]
    fn preinterned_common_tags() {
        let div = Atom::intern("div");
        let body = Atom::intern("body");
        assert_eq!(div.as_str(), "div");
        assert_eq!(body.as_str(), "body");
        // Pre-interned should have low IDs
        assert!(div.0 < 50);
        assert!(body.0 < 50);
    }

    #[test]
    fn empty_atom() {
        assert_eq!(Atom::EMPTY.as_str(), "");
    }

    #[test]
    fn const_atoms_match_preintern_order() {
        assert_eq!(Atom::TEXT, Atom::intern("#text"));
        assert_eq!(Atom::DIV, Atom::intern("div"));
        assert_eq!(Atom::ID, Atom::intern("id"));
        assert_eq!(Atom::CLASS, Atom::intern("class"));
    }

    #[test]
    fn static_table_ids_match_the_installed_bytes() {
        for (index, name) in QUALIFIED_NAMES.iter().enumerate() {
            assert_eq!(static_qualified_id(name), Some(index as u32));
            assert_eq!(Atom::intern(name).as_u32(), index as u32);
            assert_eq!(Atom::intern(name).as_str(), *name);
        }
        assert_eq!(static_qualified_id("row-7"), None);
        assert_eq!(Atom::intern_prehashed("div", 1), Atom::DIV);
    }

    #[test]
    fn prehashed_hit_matches_intern_and_a_wrong_hash_does_not_alias() {
        let hashed = hash_str("row");
        let row = Atom::intern_prehashed("row", hashed);
        assert_eq!(row, Atom::intern("row"));
        let unique = "w3cos-prehash-mismatch-row";
        let stored = Atom::intern_prehashed(unique, 1);
        assert_eq!(stored, Atom::intern(unique));
        assert_ne!(stored, row);
    }

    #[test]
    fn unhashed_bytes_roundtrip_and_stay_distinct_until_lookup() {
        let first = Atom::store_unhashed("row-7");
        let second = Atom::store_unhashed("row-7");
        assert_eq!(first.as_str(), "row-7");
        assert_eq!(second.as_str(), "row-7");
        assert_ne!(first, second);
        let interned = Atom::intern("row-7");
        assert_ne!(interned, first);
        assert_eq!(interned.as_str(), "row-7");
    }
}
