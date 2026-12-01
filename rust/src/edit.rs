// Editing through the map. Carried over from src/edit.goose.

use crate::db::Db;
use crate::fresh::{edit_mark, Fresh};
use crate::query::{match_sql, source_path};
use crate::sys;
use crate::util::{json_string, push_int, rfind, trim};

pub(crate) struct Target {
    pub id: i64,
    pub def_line: i64,
    #[allow(dead_code)]
    pub def_col: i64,
    pub sl: i64,
    pub sc: i64,
    pub el: i64,
    pub ec: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditMode {
    Replace,
    After,
    Before,
}

// The byte where `line` and `col` (UTF-16 units) are in `text`, whose lines
// start at `starts`.
pub fn offset_of(text: &[u8], starts: &[i64], line: i64, col: i64) -> i64 {
    if !(line >= 0 && (line as usize) < starts.len()) {
        return text.len() as i64;
    }
    let mut i = starts[line as usize] as usize;
    let mut units = 0;
    while i < text.len() && units < col && text[i] != b'\n' {
        let c = text[i];
        let n = if c < 0x80 { 1 } else if c < 0xE0 { 2 } else if c < 0xF0 { 3 } else { 4 };
        units += if n == 4 { 2 } else { 1 };
        i += n;
    }
    i as i64
}

// UTF-16 units from the start of the line holding `to` up to `to`.
pub fn col_of(text: &[u8], to: i64) -> i64 {
    let to = to as usize;
    let mut i = to;
    while i > 0 && text[i - 1] != b'\n' {
        i -= 1;
    }
    let mut units = 0;
    while i < to {
        let c = text[i];
        let n = if c < 0x80 { 1 } else if c < 0xE0 { 2 } else if c < 0xF0 { 3 } else { 4 };
        units += if n == 4 { 2 } else { 1 };
        i += n;
    }
    units
}

// Swan has changed `file` (at `path`), or moved its rows to match it. Its
// rows no longer come from a SCIP run, so the next refresh must rebuild
// them whatever SCIP says (no SCIP fingerprint starts with "e").
// The new fingerprint is "e" and the hash of the text Swan left. The mtime
// alone does not prove the file is still Swan's: file times move in clock
// ticks (4 ms on Linux before 6.13), and a write by someone else in the
// same tick has the same mtime. is_stale compares the text too.
// A file with no rows (a language Swan only searches, Lua say) gets a files
// row here, so its next edit is not mistaken for an outside change.
pub fn mark_edited(db: &Db, file: &[u8], path: &[u8]) {
    let st = db.prepare_or_die(
        b"
        INSERT INTO files (file, hash, rows, edited_mtime) VALUES (?1, ?3, 0, ?2)
        ON CONFLICT(file) DO UPDATE SET edited_mtime = excluded.edited_mtime, hash = excluded.hash
        ",
    );
    let mut text: Vec<u8> = Vec::new();
    sys::read_file(path, &mut text);
    st.bind_text(1, file);
    st.bind_int(2, sys::mtime_ns(path));
    st.bind_text(3, &edit_mark(&text));
    st.step_done();
}

fn line_starts(text: &[u8]) -> Vec<i64> {
    let mut starts = vec![0i64];
    for (i, &b) in text.iter().enumerate() {
        if b == b'\n' {
            starts.push((i + 1) as i64);
        }
    }
    starts
}

fn trim_end(s: &[u8]) -> &[u8] {
    let mut b = s.len();
    while b > 0 && matches!(s[b - 1], b' ' | b'\t' | b'\r' | b'\n') {
        b -= 1;
    }
    &s[..b]
}

// Blank lines off both ends, but the first line's indentation kept: an
// inserted method needs it.
fn trim_lines(s: &[u8]) -> &[u8] {
    let mut lo = 0;
    for (i, &c) in s.iter().enumerate() {
        if !matches!(c, b' ' | b'\t' | b'\r' | b'\n') {
            break;
        }
        if c == b'\n' {
            lo = i + 1;
        }
    }
    trim_end(&s[lo..])
}

pub(crate) fn count_newlines(s: &[u8]) -> i64 {
    s.iter().filter(|&&c| c == b'\n').count() as i64
}

fn is_name(s: &[u8]) -> bool {
    if s.is_empty() || s[0].is_ascii_digit() {
        return false;
    }
    s.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
}

pub(crate) fn resolve_target(db: &Db, pattern: &[u8], rel: &[u8], err: &mut Vec<u8>) -> Target {
    let mut t = Target {
        id: -1,
        def_line: -1,
        def_col: -1,
        sl: -1,
        sc: -1,
        el: -1,
        ec: -1,
    };
    if rel.is_empty() {
        err.extend_from_slice(b"relative_path is required for an edit");
        return t;
    }
    let (sql, bind) = match_sql(pattern, false);
    let st = db.prepare_or_die(sql);
    st.bind_text(1, bind);
    st.bind_text(2, rel);
    st.bind_int(3, 5);
    let mut n = 0i64;
    let mut names: Vec<u8> = Vec::new();
    while st.step_checked() {
        n += 1;
        let file = st.col_text(4);
        if !names.is_empty() {
            names.extend_from_slice(b", ");
        }
        names.extend_from_slice(&st.col_text(1));
        names.extend_from_slice(b" (");
        names.extend_from_slice(&file);
        names.push(b':');
        push_int(&mut names, st.col_int(5) + 1);
        names.push(b')');
        if n == 1 {
            t.id = st.col_int(0);
        }
    }
    drop(st);
    if n == 0 {
        err.extend_from_slice(b"no symbol matches '");
        err.extend_from_slice(pattern);
        err.extend_from_slice(b"' in ");
        err.extend_from_slice(rel);
        t.id = -1;
        return t;
    }
    if n > 1 {
        err.extend_from_slice(b"'");
        err.extend_from_slice(pattern);
        err.extend_from_slice(b"' matches ");
        push_int(err, n);
        err.extend_from_slice(b" symbols in ");
        err.extend_from_slice(rel);
        err.extend_from_slice(b": ");
        err.extend_from_slice(&names);
        err.extend_from_slice(b"; pass a more specific name_path");
        t.id = -1;
        return t;
    }
    let q = db.prepare_or_die(
        b"
        SELECT def_line, def_col, body_start, body_start_col, body_end, body_end_col,
               body_start IS NOT NULL AND body_start_col IS NOT NULL
        FROM symbols WHERE id = ?1
        ",
    );
    q.bind_int(1, t.id);
    if q.step_checked() {
        t.def_line = q.col_int(0);
        t.def_col = q.col_int(1);
        if q.col_int(6) == 1 {
            t.sl = q.col_int(2);
            t.sc = q.col_int(3);
            t.el = q.col_int(4);
            t.ec = q.col_int(5);
        }
    }
    t
}

pub(crate) fn shift_span(
    db: &Db,
    file: &[u8],
    sl: i64,
    sc: i64,
    el: i64,
    ec: i64,
    nel: i64,
    nec: i64,
    keep: i64,
) {
    let moved = |l: &str, c: &str| -> Vec<u8> {
        format!(
            "{l} = CASE WHEN {l} > ?2 OR ({l} = ?2 AND {c} >= ?3) THEN {l} + ?4 - ?2 ELSE {l} END, \
             {c} = CASE WHEN {l} = ?2 AND {c} >= ?3 THEN {c} - ?3 + ?5 ELSE {c} END"
        )
        .into_bytes()
    };
    let inside = |l: &str, c: &str| -> Vec<u8> {
        format!("({l} > ?2 OR ({l} = ?2 AND {c} >= ?3)) AND ({l} < ?4 OR ({l} = ?4 AND {c} < ?5))")
            .into_bytes()
    };
    let run = |sql: &[u8], a: i64, b: i64, c: i64, d: i64| {
        let st = db.prepare_or_die(sql);
        st.bind_text(1, file);
        st.bind_int(2, a);
        st.bind_int(3, b);
        st.bind_int(4, c);
        st.bind_int(5, d);
        st.bind_int(6, keep);
        st.step_done();
    };
    db.exec_or_die(b"SAVEPOINT swan_shift;");
    if el > sl || ec > sc {
        let mut del_sql = b"DELETE FROM occurrences WHERE file = ?1 AND ".to_vec();
        del_sql.extend_from_slice(&inside("start_line", "start_col"));
        run(&del_sql, sl, sc, el, ec);

        let mut sym_sql = b"
            UPDATE symbols SET def_file = NULL, def_line = NULL, def_col = NULL, body_start = NULL, body_end = NULL,
                               body_start_col = NULL, body_end_col = NULL, in_repo = 0
            WHERE def_file = ?1 AND id != ?6 AND "
            .to_vec();
        sym_sql.extend_from_slice(&inside("def_line", "def_col"));
        run(&sym_sql, sl, sc, el, ec);
    }
    let mut occ_mv = b"UPDATE occurrences SET ".to_vec();
    occ_mv.extend_from_slice(&moved("start_line", "start_col"));
    occ_mv.extend_from_slice(b", ");
    occ_mv.extend_from_slice(&moved("end_line", "end_col"));
    occ_mv.extend_from_slice(b" WHERE file = ?1");
    run(&occ_mv, el, ec, nel, nec);

    let mut sym_mv = b"UPDATE symbols SET ".to_vec();
    sym_mv.extend_from_slice(&moved("def_line", "def_col"));
    sym_mv.extend_from_slice(b", ");
    sym_mv.extend_from_slice(&moved("body_start", "body_start_col"));
    sym_mv.extend_from_slice(b", ");
    sym_mv.extend_from_slice(&moved("body_end", "body_end_col"));
    sym_mv.extend_from_slice(b" WHERE def_file = ?1");
    run(&sym_mv, el, ec, nel, nec);
    db.exec_or_die(b"RELEASE swan_shift;");
}

pub(crate) fn end_of(line: i64, col: i64, inserted: &[u8]) -> (i64, i64) {
    let nl = count_newlines(inserted);
    let end_col = col_of(inserted, inserted.len() as i64);
    (line + nl, if nl > 0 { end_col } else { col + end_col })
}

fn used_by(db: &Db, id: i64, out: &mut Vec<u8>) {
    let st = db.prepare_or_die(
        b"SELECT count(*), count(DISTINCT file) FROM occurrences WHERE symbol_id = ?1 AND is_def = 0",
    );
    st.bind_int(1, id);
    let mut refs = 0;
    let mut files = 0;
    if st.step_checked() {
        refs = st.col_int(0);
        files = st.col_int(1);
    }
    out.extend_from_slice(b",\"used_by\":{\"references\":");
    push_int(out, refs);
    out.extend_from_slice(b",\"files\":");
    push_int(out, files);
    out.extend_from_slice(
        b",\"next\":\"get_callers on this symbol lists them; check those that depend on what changed\"}",
    );
}

pub(crate) fn edit_symbol(
    db: &Db,
    fr: &Fresh,
    mode: EditMode,
    pattern: &[u8],
    rel: &[u8],
    body: &[u8],
    out: &mut Vec<u8>,
) -> bool {
    let mut err: Vec<u8> = Vec::new();
    let t = resolve_target(db, pattern, rel, &mut err);
    if t.id < 0 {
        out.extend_from_slice(&err);
        return false;
    }
    if mode != EditMode::Before && t.sl < 0 {
        out.push(b'\'');
        out.extend_from_slice(pattern);
        out.extend_from_slice(
            b"' has no known body span (only functions, methods, classes and other \
              blocks do); use insert_before_symbol, or edit the file directly",
        );
        return false;
    }
    if fr.is_stale(rel) {
        out.extend_from_slice(rel);
        out.extend_from_slice(
            b" changed since the map was built, so its positions can't be trusted. \
              Refresh the map (scripts/refresh-repo.sh) and try again.",
        );
        return false;
    }
    let path = source_path(db, rel);
    let mut text: Vec<u8> = Vec::new();
    if !sys::read_file(&path, &mut text) {
        out.extend_from_slice(b"cannot read ");
        out.extend_from_slice(&path);
        return false;
    }
    let starts = line_starts(&text);
    let code = if mode == EditMode::Replace { trim(body) } else { trim_lines(body) };

    let mut updated: Vec<u8> = Vec::new();
    let (a, b, n);
    match mode {
        EditMode::Replace => {
            let so = offset_of(&text, &starts, t.sl, t.sc) as usize;
            let eo = offset_of(&text, &starts, t.el, t.ec) as usize;
            updated.extend_from_slice(&text[..so]);
            updated.extend_from_slice(code);
            updated.extend_from_slice(&text[eo..]);
            a = t.sl;
            b = t.el;
            n = count_newlines(code) + 1;
        }
        EditMode::After => {
            let at = if t.el + 1 >= 0 && ((t.el + 1) as usize) < starts.len() {
                starts[(t.el + 1) as usize] as usize
            } else {
                text.len()
            };
            updated.extend_from_slice(&text[..at]);
            if at == text.len() && at > 0 && text[at - 1] != b'\n' {
                updated.push(b'\n');
            }
            updated.push(b'\n');
            updated.extend_from_slice(code);
            updated.push(b'\n');
            updated.extend_from_slice(&text[at..]);
            a = t.el + 1;
            b = t.el;
            n = count_newlines(code) + 2;
        }
        EditMode::Before => {
            let line = if t.sl >= 0 { t.sl } else { t.def_line };
            let at = if line >= 0 && (line as usize) < starts.len() {
                starts[line as usize] as usize
            } else {
                text.len()
            };
            updated.extend_from_slice(&text[..at]);
            updated.extend_from_slice(code);
            updated.extend_from_slice(b"\n\n");
            updated.extend_from_slice(&text[at..]);
            a = line;
            b = line - 1;
            n = count_newlines(code) + 2;
        }
    }
    if !sys::write_file_atomic(&path, &updated) {
        out.extend_from_slice(b"cannot write ");
        out.extend_from_slice(&path);
        return false;
    }
    if mode == EditMode::Replace {
        let (nel, nec) = end_of(t.sl, t.sc, code);
        shift_span(db, rel, t.sl, t.sc, t.el, t.ec, nel, nec, t.id);
    } else {
        shift_span(db, rel, a, 0, a, 0, a + n, 0, t.id);
    }
    mark_edited(db, rel, &path);
    out.extend_from_slice(b"{\"edited\":");
    json_string(out, rel);
    out.extend_from_slice(b",\"lines\":[");
    push_int(out, a + 1);
    out.push(b',');
    push_int(out, a + n);
    out.extend_from_slice(b"],\"line_delta\":");
    push_int(out, n - (b - a + 1));
    out.extend_from_slice(
        b",\"map\":\"positions in this file were shifted to match; uses inside the new code appear after the next refresh\"",
    );
    used_by(db, t.id, out);
    out.push(b'}');
    true
}

#[derive(Clone, Copy)]
struct Site {
    line: i64,
    col: i64,
    end_col: i64,
}

fn flush_rename_file(
    db: &Db,
    cur: &[u8],
    sites: &[Site],
    old_name: &[u8],
    new_name: &[u8],
) -> i64 {
    if cur.is_empty() || sites.is_empty() {
        return 0;
    }
    let path = source_path(db, cur);
    let mut text: Vec<u8> = Vec::new();
    if !sys::read_file(&path, &mut text) {
        return 0;
    }
    let starts = line_starts(&text);
    let mut cuts: Vec<usize> = Vec::new();
    let mut done: Vec<Site> = Vec::new();
    for &s in sites {
        let so = offset_of(&text, &starts, s.line, s.col) as usize;
        let eo = offset_of(&text, &starts, s.line, s.end_col) as usize;
        if eo <= text.len() && so <= eo && &text[so..eo] == old_name {
            cuts.push(so);
            cuts.push(eo);
            done.push(s);
        }
    }
    let mut updated: Vec<u8> = Vec::new();
    let mut k = cuts.len();
    let mut at = 0usize;
    while k > 0 {
        k -= 2;
        updated.extend_from_slice(&text[at..cuts[k]]);
        updated.extend_from_slice(new_name);
        at = cuts[k + 1];
    }
    updated.extend_from_slice(&text[at..]);

    if !sys::write_file_atomic(&path, &updated) {
        return 0;
    }
    let d = new_name.len() as i64 - old_name.len() as i64;
    let shift = |sql: &[u8], line: i64, col: i64| {
        let st = db.prepare_or_die(sql);
        st.bind_text(1, cur);
        st.bind_int(2, line);
        st.bind_int(3, col);
        st.bind_int(4, d);
        st.step_done();
    };
    db.exec_or_die(b"SAVEPOINT swan_rename;");
    for s in done {
        shift(
            b"UPDATE occurrences SET start_col = start_col + ?4, end_col = end_col + ?4 WHERE file = ?1 AND start_line = ?2 AND start_col > ?3",
            s.line,
            s.col,
        );
        shift(
            b"UPDATE occurrences SET end_col = end_col + ?4 WHERE file = ?1 AND start_line = ?2 AND start_col = ?3",
            s.line,
            s.col,
        );
        shift(
            b"UPDATE symbols SET def_col = def_col + ?4 WHERE def_file = ?1 AND def_line = ?2 AND def_col > ?3",
            s.line,
            s.col,
        );
        shift(
            b"UPDATE symbols SET body_start_col = body_start_col + ?4 WHERE def_file = ?1 AND body_start = ?2 AND body_start_col > ?3",
            s.line,
            s.col,
        );
        shift(
            b"UPDATE symbols SET body_end_col = body_end_col + ?4 WHERE def_file = ?1 AND body_end = ?2 AND body_end_col > ?3",
            s.line,
            s.col,
        );
    }
    db.exec_or_die(b"RELEASE swan_rename;");
    mark_edited(db, cur, &path);
    1
}

pub fn rename_symbol(
    db: &Db,
    fr: &Fresh,
    pattern: &[u8],
    rel: &[u8],
    new_name: &[u8],
    apply: bool,
    out: &mut Vec<u8>,
) -> bool {
    let mut err: Vec<u8> = Vec::new();
    let t = resolve_target(db, pattern, rel, &mut err);
    if t.id < 0 {
        out.extend_from_slice(&err);
        return false;
    }
    if !is_name(new_name) {
        out.extend_from_slice(b"new_name must be an identifier: '");
        out.extend_from_slice(new_name);
        out.push(b'\'');
        return false;
    }
    let mut old_name: Vec<u8> = Vec::new();
    let mut old_path: Vec<u8> = Vec::new();
    let q = db.prepare_or_die(b"SELECT name, name_path FROM symbols WHERE id = ?1");
    q.bind_int(1, t.id);
    if q.step_checked() {
        old_name = q.col_text(0);
        old_path = q.col_text(1);
    }
    drop(q);
    if old_name == new_name {
        out.extend_from_slice(b"new_name is the current name");
        return false;
    }

    let mut new_path: Vec<u8> = Vec::new();
    let cut = rfind(&old_path, b"/");
    if cut >= 0 {
        new_path.extend_from_slice(&old_path[..(cut as usize) + 1]);
    }
    new_path.extend_from_slice(new_name);

    let cf = db.prepare_or_die(
        b"
        SELECT name_path, kind, def_file, def_line FROM symbols
        WHERE in_repo = 1 AND name_path = ?1 AND (instr(?1, '/') > 0 OR def_file = ?2)
        ",
    );
    cf.bind_text(1, &new_path);
    cf.bind_text(2, rel);
    let mut conflicts: Vec<u8> = Vec::new();
    let mut nconf = 0i64;
    while cf.step_checked() {
        if nconf > 0 {
            conflicts.push(b',');
        }
        nconf += 1;
        conflicts.extend_from_slice(b"{\"name_path\":");
        json_string(&mut conflicts, &cf.col_text(0));
        conflicts.extend_from_slice(b",\"kind\":");
        json_string(&mut conflicts, &cf.col_text(1));
        conflicts.extend_from_slice(b",\"relative_path\":");
        json_string(&mut conflicts, &cf.col_text(2));
        conflicts.extend_from_slice(b",\"line\":");
        push_int(&mut conflicts, cf.col_int(3) + 1);
        conflicts.push(b'}');
    }
    drop(cf);

    db.exec_or_die(
        b"DROP TABLE IF EXISTS temp.rename_family; CREATE TEMP TABLE rename_family (id INTEGER PRIMARY KEY);",
    );
    let fam = db.prepare_or_die(
        b"
        WITH RECURSIVE f(id) AS (
            SELECT ?1
            UNION
            SELECT CASE WHEN r.symbol_id = f.id THEN r.related_id ELSE r.symbol_id END
            FROM f JOIN relationships r ON (r.symbol_id = f.id OR r.related_id = f.id) AND r.is_impl = 1
            JOIN symbols o ON o.id = CASE WHEN r.symbol_id = f.id THEN r.related_id ELSE r.symbol_id END
            WHERE o.in_repo = 1 AND o.name = ?2 AND o.kind IN ('method', 'function', 'getter', 'setter'))
        INSERT INTO temp.rename_family SELECT id FROM f
        ",
    );
    fam.bind_int(1, t.id);
    fam.bind_text(2, &old_name);
    fam.step_done();
    drop(fam);

    let afam = db.prepare_or_die(
        b"
        WITH RECURSIVE cls(id) AS (
            SELECT c.id FROM symbols a JOIN symbols c
                ON c.def_file = a.def_file AND a.name_path = c.name_path || '/' || a.name AND c.kind IN ('class', 'interface')
            WHERE a.id = ?1 AND a.kind IN ('variable', 'property', 'field')
            UNION
            SELECT CASE WHEN r.symbol_id = cls.id THEN r.related_id ELSE r.symbol_id END
            FROM cls JOIN relationships r ON (r.symbol_id = cls.id OR r.related_id = cls.id) AND r.is_impl = 1
            JOIN symbols o ON o.id = CASE WHEN r.symbol_id = cls.id THEN r.related_id ELSE r.symbol_id END
            WHERE o.in_repo = 1 AND o.kind IN ('class', 'interface'))
        INSERT OR IGNORE INTO temp.rename_family
            SELECT a.id FROM cls JOIN symbols c ON c.id = cls.id JOIN symbols a
                ON a.def_file = c.def_file AND a.name = ?2 AND a.name_path = c.name_path || '/' || ?2
            WHERE a.in_repo = 1 AND a.kind IN ('variable', 'property', 'field')
        ",
    );
    afam.bind_int(1, t.id);
    afam.bind_text(2, &old_name);
    afam.step_done();
    drop(afam);

    let mut also: Vec<u8> = Vec::new();
    let aq = db.prepare_or_die(
        b"SELECT s.name_path FROM temp.rename_family f JOIN symbols s ON s.id = f.id WHERE f.id != ?1 ORDER BY s.name_path",
    );
    aq.bind_int(1, t.id);
    while aq.step_checked() {
        if !also.is_empty() {
            also.push(b',');
        }
        json_string(&mut also, &aq.col_text(0));
    }
    drop(aq);

    let sites_q = db.prepare_or_die(
        b"
        SELECT file, start_line, start_col, end_line, end_col, is_def FROM occurrences
        WHERE symbol_id IN (SELECT id FROM temp.rename_family) ORDER BY file, start_line, start_col
        ",
    );
    let mut plan: Vec<u8> = Vec::new();
    let mut skipped: Vec<u8> = Vec::new();
    let mut stale_files: Vec<u8> = Vec::new();
    let mut nsites = 0i64;
    let mut nskip = 0i64;
    let mut nstale = 0i64;
    let mut nfiles = 0i64;
    let mut cur: Vec<u8> = Vec::new();
    let mut text: Vec<u8> = Vec::new();
    let mut starts: Vec<i64> = Vec::new();
    let mut readable = false;
    while sites_q.step_checked() {
        let file = sites_q.col_text(0);
        if file != cur {
            cur = file.clone();
            nfiles += 1;
            text.clear();
            readable = sys::read_file(&source_path(db, &file), &mut text);
            if readable {
                starts = line_starts(&text);
            }
            if fr.is_stale(&file) {
                if nstale > 0 {
                    stale_files.push(b',');
                }
                nstale += 1;
                json_string(&mut stale_files, &file);
            }
        }
        let line = sites_q.col_int(1);
        let col = sites_q.col_int(2);
        let el = sites_q.col_int(3);
        let ec = sites_q.col_int(4);
        let mut ok = readable && el == line;
        if ok {
            let so = offset_of(&text, &starts, line, col) as usize;
            let eo = offset_of(&text, &starts, line, ec) as usize;
            ok = eo <= text.len() && so <= eo && &text[so..eo] == old_name.as_slice();
        }
        let mut entry: Vec<u8> = Vec::new();
        entry.extend_from_slice(b"{\"relative_path\":");
        json_string(&mut entry, &file);
        entry.extend_from_slice(b",\"line\":");
        push_int(&mut entry, line + 1);
        entry.extend_from_slice(b",\"column\":");
        push_int(&mut entry, col + 1);
        if sites_q.col_int(5) == 1 {
            entry.extend_from_slice(b",\"definition\":true");
        }
        if !ok {
            entry.extend_from_slice(
                b",\"why\":\"the text there is not the old name (an alias, a re-export or a generated use)\"",
            );
        }
        entry.push(b'}');
        if ok {
            if nsites > 0 {
                plan.push(b',');
            }
            nsites += 1;
            plan.extend_from_slice(&entry);
        } else {
            if nskip > 0 {
                skipped.push(b',');
            }
            nskip += 1;
            skipped.extend_from_slice(&entry);
        }
    }
    drop(sites_q);

    out.extend_from_slice(b"{\"rename\":");
    json_string(out, &old_path);
    out.extend_from_slice(b",\"to\":");
    json_string(out, &new_path);
    if !also.is_empty() {
        out.extend_from_slice(b",\"also_renamed\":[");
        out.extend_from_slice(&also);
        out.push(b']');
    }
    out.extend_from_slice(b",\"files\":");
    push_int(out, nfiles);
    out.extend_from_slice(b",\"sites\":[");
    out.extend_from_slice(&plan);
    out.extend_from_slice(b"],\"skipped\":[");
    out.extend_from_slice(&skipped);
    out.extend_from_slice(b"],\"conflicts\":[");
    out.extend_from_slice(&conflicts);
    out.extend_from_slice(b"],\"stale_files\":[");
    out.extend_from_slice(&stale_files);
    out.extend_from_slice(b"],\"not_covered\":\"strings, comments, docs and uses by name at run time\"");

    if !apply {
        out.extend_from_slice(b",\"applied\":false}");
        return true;
    }
    if nconf > 0 || nstale > 0 {
        out.extend_from_slice(b",\"applied\":false,\"refused\":\"");
        if nconf > 0 {
            out.extend_from_slice(b"a symbol with the new name already exists there. ");
        }
        if nstale > 0 {
            out.extend_from_slice(b"some files changed since the map was built; refresh first.");
        }
        out.extend_from_slice(b"\"}");
        return false;
    }

    let again = db.prepare_or_die(
        b"
        SELECT file, start_line, start_col, end_line, end_col FROM occurrences
        WHERE symbol_id IN (SELECT id FROM temp.rename_family) ORDER BY file, start_line DESC, start_col DESC
        ",
    );
    let mut sites: Vec<Site> = Vec::new();
    cur.clear();
    let mut written = 0i64;
    while again.step_checked() {
        let file = again.col_text(0);
        if file != cur {
            written += flush_rename_file(db, &cur, &sites, &old_name, new_name);
            sites.clear();
            cur = file;
        }
        if again.col_int(3) == again.col_int(1) {
            sites.push(Site {
                line: again.col_int(1),
                col: again.col_int(2),
                end_col: again.col_int(4),
            });
        }
    }
    drop(again);
    written += flush_rename_file(db, &cur, &sites, &old_name, new_name);

    let mut members: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mq = db.prepare_or_die(
        b"SELECT s.name_path, s.def_file FROM temp.rename_family f JOIN symbols s ON s.id = f.id",
    );
    while mq.step_checked() {
        members.push((mq.col_text(0), mq.col_text(1)));
    }
    drop(mq);

    let rn = db.prepare_or_die(
        b"
        UPDATE symbols SET name_path = ?3 || substr(name_path, length(?2) + 1)
        WHERE def_file = ?4 AND (name_path = ?2 OR name_path LIKE ?2 || '/%')
        ",
    );
    for (was, df) in members {
        let mut now: Vec<u8> = Vec::new();
        let c2 = rfind(&was, b"/");
        if c2 >= 0 {
            now.extend_from_slice(&was[..(c2 as usize) + 1]);
        }
        now.extend_from_slice(new_name);
        rn.reset();
        rn.bind_text(2, &was);
        rn.bind_text(3, &now);
        rn.bind_text(4, &df);
        rn.step_done();
    }
    drop(rn);

    let nm = db.prepare_or_die(
        b"UPDATE symbols SET name = ?1 WHERE id IN (SELECT id FROM temp.rename_family)",
    );
    nm.bind_text(1, new_name);
    nm.step_done();

    out.extend_from_slice(b",\"applied\":true,\"files_written\":");
    push_int(out, written);
    out.push(b'}');
    true
}
