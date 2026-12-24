//! Compiler indexes may omit tokens inside Rust macro arguments. Keep these
//! name matches outside the resolved graph, even for an apparently unique name.
use crate::{db::Db, fresh::Fresh, query::meta_value, sys, treesitter as ts};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Component;
use std::sync::OnceLock;

const MAX_FILE: usize = 1024 * 1024;
const MAX_BYTES: usize = 16 * MAX_FILE;
const MAX_FILES: usize = 256;

struct Kinds {
    invocation: i64,
    group: i64,
    ident: i64,
    attr: i64,
    function: i64,
}

fn kinds() -> &'static Kinds {
    static K: OnceLock<Kinds> = OnceLock::new();
    K.get_or_init(|| Kinds {
        invocation: ts::rust_kind("macro_invocation"),
        group: ts::rust_kind("token_tree"),
        ident: ts::rust_kind("identifier"),
        attr: ts::rust_kind("attribute_item"),
        function: ts::rust_kind("function_item"),
    })
}

fn text<'a>(n: &[i32], src: &'a [u8], i: i64) -> &'a [u8] {
    &src[ts::start(n, i) as usize..ts::end(n, i) as usize]
}

fn sibling(n: &[i32], i: i64) -> Option<i64> {
    let mut j = ts::next(n, i);
    while j >= 0 && ts::flags(n, j) & ts::F_EXTRA as i64 != 0 {
        j = ts::next(n, j);
    }
    (j >= 0).then_some(j)
}

fn test_after(n: &[i32], src: &[u8], attr: i64) -> Option<((i64, i64), i64)> {
    if text(n, src, attr)
        .iter()
        .filter(|c| !c.is_ascii_whitespace())
        .copied()
        .ne(b"#[test]".iter().copied())
    {
        return None;
    }
    let mut i = sibling(n, attr)?;
    while ts::sym(n, i) == kinds().attr {
        i = sibling(n, i)?;
    }
    if ts::sym(n, i) != kinds().function {
        return None;
    }
    let mut child = ts::first(n, i);
    while child >= 0 {
        if ts::sym(n, child) == kinds().ident {
            return Some(((ts::row(n, child), column(n, src, child)?), ts::end(n, i)));
        }
        child = ts::next(n, child);
    }
    None
}

#[derive(Default)]
struct Parsed {
    tests: BTreeSet<(i64, i64)>,
    sites: Vec<(i64, i64, bool)>,
}

// Tree-sitter supplies byte offsets. The flattened map uses UTF-16 columns.
fn column(n: &[i32], src: &[u8], i: i64) -> Option<i64> {
    let end = ts::start(n, i) as usize;
    let begin = end.checked_sub(ts::col(n, i) as usize)?;
    Some(
        std::str::from_utf8(&src[begin..end])
            .ok()?
            .encode_utf16()
            .count() as i64,
    )
}

fn call_token(n: &[i32], src: &[u8], i: i64, name: &[u8]) -> bool {
    let token = text(n, src, i);
    if token.strip_prefix(b"r#").unwrap_or(token) != name {
        return false;
    }
    sibling(n, i)
        .is_some_and(|j| ts::sym(n, j) == kinds().group && text(n, src, j).starts_with(b"("))
}

struct Cursor<'a> {
    nodes: &'a [i32],
    src: &'a [u8],
    name: &'a [u8],
    macro_end: i64,
    test_end: i64,
}

impl Cursor<'_> {
    fn visit(&mut self, i: i64, result: &mut Parsed) -> Option<()> {
        let pos = ts::start(self.nodes, i);
        let kind = ts::sym(self.nodes, i);
        if kind == kinds().invocation {
            self.macro_end = ts::end(self.nodes, i);
        } else if kind == kinds().attr && pos >= self.macro_end {
            if let Some((location, end)) = test_after(self.nodes, self.src, i) {
                result.tests.insert(location);
                self.test_end = end;
            }
        } else if self.is_call(i, kind, pos) {
            result.sites.push((
                ts::row(self.nodes, i),
                column(self.nodes, self.src, i)?,
                pos < self.test_end,
            ));
        }
        Some(())
    }

    fn is_call(&self, i: i64, kind: i64, pos: i64) -> bool {
        if kind != kinds().ident || pos >= self.macro_end || self.name.is_empty() {
            return false;
        }
        call_token(self.nodes, self.src, i, self.name)
    }
}

fn parse(src: &[u8], name: &[u8]) -> Option<Parsed> {
    let mut nodes = Vec::new();
    if !ts::parse(b"rust", src, &mut nodes) {
        return None;
    }
    let n = &nodes;
    let mut cursor = Cursor {
        nodes: n,
        src,
        name,
        macro_end: -1,
        test_end: -1,
    };
    let mut result = Parsed::default();
    for i in 0..(n.len() / ts::R) as i64 {
        if ts::flags(n, i) & ts::F_ERROR as i64 != 0 {
            return None;
        }
        cursor.visit(i, &mut result)?;
    }
    Some(result)
}

// Only read regular, mapped, fresh Rust files below the source root.
fn mapped_path(db: &Db, file: &[u8]) -> Option<std::path::PathBuf> {
    let root = meta_value(db, b"root");
    if root.is_empty() {
        return None;
    }
    let mut path = sys::path(&root).to_owned();
    for part in sys::path(file).components() {
        let Component::Normal(name) = part else {
            return None;
        };
        path.push(name);
        if path.symlink_metadata().ok()?.is_symlink() {
            return None;
        }
    }
    Some(path)
}

fn source(db: &Db, fr: &Fresh, file: &[u8]) -> Option<Vec<u8>> {
    if !file.ends_with(b".rs") || fr.is_stale(file) {
        return None;
    }
    let path = mapped_path(db, file)?;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    f.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MAX_FILE && !fr.is_stale(file)).then_some(bytes)
}

#[derive(Default)]
pub struct InlineTests(HashMap<Vec<u8>, BTreeSet<(i64, i64)>>);
impl InlineTests {
    pub fn has(&mut self, db: &Db, fr: &Fresh, path: &[u8], position: (i64, i64)) -> bool {
        if !path.ends_with(b".rs") {
            return false;
        }
        self.0
            .entry(path.to_vec())
            .or_insert_with(|| {
                source(db, fr, path)
                    .and_then(|src| parse(&src, b""))
                    .unwrap_or_default()
                    .tests
            })
            .contains(&position)
    }
}

#[derive(Serialize)]
struct Site {
    relative_path: String,
    line: i64,
    column: i64,
    is_test: bool,
    by_name: bool,
}

fn unindexed(db: &Db, file: &[u8], parsed: Parsed) -> Vec<Site> {
    let st = db.prepare_or_die(
        b"SELECT 1 FROM occurrences WHERE file=?1 AND start_line=?2 AND start_col=?3 LIMIT 1",
    );
    let mut result = Vec::new();
    for (line, col, is_test) in parsed.sites {
        st.bind_text(1, file);
        st.bind_int(2, line);
        st.bind_int(3, col);
        let present = st.step_checked();
        st.reset();
        if !present {
            result.push(Site {
                relative_path: String::from_utf8_lossy(file).into_owned(),
                line: line + 1,
                column: col + 1,
                is_test,
                by_name: true,
            });
        }
    }
    result
}

#[derive(Default)]
pub struct Scan {
    candidates: Vec<Site>,
    partial: bool,
    bytes: usize,
}

impl Scan {
    fn collect(&mut self, db: &Db, fr: &Fresh, name: &[u8]) {
        let files =
            db.prepare_or_die(b"SELECT file FROM files WHERE file GLOB '*.rs' ORDER BY file");
        let mut count = 0;
        while files.step_checked() {
            if count >= MAX_FILES || self.bytes >= MAX_BYTES {
                self.partial = true;
                break;
            }
            count += 1;
            let file = files.col_text(0);
            if let Some(sites) = self.in_file(db, fr, &file, name) {
                self.candidates.extend(sites);
            } else {
                self.partial = true;
            }
            if self.candidates.len() > 500 {
                self.partial = true;
                self.candidates.truncate(500);
                break;
            }
        }
    }

    fn in_file(&mut self, db: &Db, fr: &Fresh, file: &[u8], name: &[u8]) -> Option<Vec<Site>> {
        let src = source(db, fr, file)?;
        self.bytes += src.len();
        if self.bytes > MAX_BYTES {
            return None;
        }
        if !src.contains(&b'!') || memchr::memmem::find(&src, name).is_none() {
            return Some(Vec::new());
        }
        Some(unindexed(db, file, parse(&src, name)?))
    }

    // A non-substring reference query has a single leaf name, even when
    // multiple definitions match. Scan each mapped Rust file at most once.
    pub fn new(db: &Db, fr: &Fresh, pattern: &[u8]) -> Self {
        let mut scan = Self::default();
        let name = pattern.rsplit(|c| *c == b'/').next().unwrap_or_default();
        if name.is_empty() {
            scan.partial = true;
        } else {
            scan.collect(db, fr, name);
        }
        scan
    }

    pub fn append(&self, remaining: i64, out: &mut Vec<u8>) {
        let count = self.candidates.len().min(remaining.max(0) as usize);
        out.extend_from_slice(b",\"macro_candidates\":");
        serde_json::to_writer(&mut *out, &self.candidates[..count])
            .expect("serialize candidate list");
        let partial = self.partial || remaining <= 0 || count < self.candidates.len();
        out.extend_from_slice(if partial {
            b",\"macro_scan\":\"partial\""
        } else {
            b",\"macro_scan\":\"checked\""
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn macro_calls_are_candidates_only() {
        let src = br##"
#[test]
#[should_panic]
fn check() {
    assert_eq!(foo(2), foo /* gap */ (1));
    assert!(other::foo(4));
    println!("foo(4)"); // foo(3)
    assert!(r#"foo(3)"# == "");
    foo(4);
}
fn normal(){ log!(foo(8)); }
"##;
        let p = parse(src, b"foo").unwrap();
        assert_eq!(p.tests, BTreeSet::from([(3, 3)]));
        assert_eq!(
            p.sites.iter().map(|s| (s.0, s.2)).collect::<Vec<_>>(),
            vec![(4, true), (4, true), (5, true), (10, false)]
        );
    }

    #[test]
    fn utf16_and_same_line_neighbors() {
        let src =
            r#"#[test] fn first(){ assert!("🧪" == call(1)); } fn second(){ emit!(call(2)); }"#;
        let p = parse(src.as_bytes(), b"call").unwrap();
        assert_eq!(p.tests, BTreeSet::from([(0, 11)]));
        assert_eq!(p.sites.len(), 2);
        assert_eq!(
            p.sites[0],
            (
                0,
                src.split_once("call").unwrap().0.encode_utf16().count() as i64,
                true
            )
        );
        assert!(!p.sites[1].2);
    }

    #[test]
    fn malformed_source_is_inconclusive() {
        assert!(parse(b"fn bad( { assert!(call(2)); }", b"call").is_none());
    }
}
