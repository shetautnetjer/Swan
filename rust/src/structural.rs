// Structural search, ast-grep style: `$X.unwrap()` finds every call of
// unwrap on anything, by the syntax tree rather than by text, in every
// language Swan bundles a tree-sitter grammar for. Each match is tied to the
// symbol it sits in, from the map. Carried over from src/structural.goose;
// the rewrite (rewrite_pattern) is an edit and comes with stage 6.

use crate::db::Db;
use crate::edit::{col_of, end_of, mark_edited, shift_span};
use crate::fresh::Fresh;
use crate::query::meta_value;
use crate::sys;
use crate::treesitter::{fill_template, language_of_path, Pattern};
use crate::util::{find, json_string, push_int, split};

const STRUCT_LANGS: [&[u8]; 17] = [
    b"typescript", b"tsx", b"javascript", b"python", b"rust", b"java", b"c", b"cpp", b"cuda", b"kotlin", b"lua", b"glsl",
    b"hlsl", b"wgsl", b"gdscript", b"csharp", b"php",
];

fn valid_rel_in_repo(root: &[u8], rel: &[u8]) -> bool {
    if rel.is_empty() {
        return true;
    }
    if rel[0] == b'/' || rel.split(|&c| c == b'/').any(|part| part == b"..") {
        return false;
    }
    let Some(canon_root) = sys::realpath(root) else {
        return false;
    };
    let joined = [root, b"/", rel].concat();
    if let Some(canon_target) = sys::realpath(&joined) {
        if !crate::serve_repo::map_covers(&canon_root, &canon_target) {
            return false;
        }
    }
    true
}

// The repo's files under rel with a grammar (of `lang`, if given), relative
// to the repo, one per line.
fn structural_files(fr: &Fresh, root: &[u8], rel: &[u8], lang: &[u8]) -> Vec<u8> {
    let mut files: Vec<u8> = Vec::new();
    if !valid_rel_in_repo(root, rel) {
        return files;
    }
    let base: Vec<u8> = if !rel.is_empty() { [root, b"/", rel].concat() } else { root.to_vec() };
    let mut take = |full: &[u8]| {
        let l = language_of_path(full);
        if !l.is_empty() && (lang.is_empty() || l == lang) {
            files.extend_from_slice(&full[root.len() + 1..]);
            files.push(b'\n');
        }
    };
    if sys::file_exists(&base) {
        take(&base);
    } else {
        fr.walk.each_file(&base, |full, _| take(full));
    }
    files
}

fn first_line(s: &[u8]) -> &[u8] {
    let nl = find(s, b"\n");
    let one = if nl >= 0 { &s[..nl as usize] } else { s };
    if one.len() > 200 {
        &one[..200]
    } else {
        one
    }
}

fn count_newlines(s: &[u8]) -> i64 {
    s.iter().filter(|&&c| c == b'\n').count() as i64
}

pub fn search_pattern(db: &Db, fr: &Fresh, pattern: &[u8], lang: &[u8], rel: &[u8], limit: i64, out: &mut Vec<u8>) -> bool {
    if pattern.is_empty() {
        out.extend_from_slice(b"pattern is required");
        return false;
    }
    let mut root = meta_value(db, b"root");
    if root.is_empty() {
        out.extend_from_slice(b"the map does not record its repo; rebuild it with swan map");
        return false;
    }
    if root[root.len() - 1] == b'/' {
        root.pop();
    }
    if !valid_rel_in_repo(&root, rel) {
        out.extend_from_slice(b"relative_path must stay inside the repository");
        return false;
    }
    let files = structural_files(fr, &root, rel, lang);
    let mut skipped: Vec<u8> = Vec::new();
    let mut searched: i64 = 0;
    let mut n: i64 = 0;
    let mut body: Vec<u8> = Vec::new();
    let mut pat = Pattern::default();
    for l in STRUCT_LANGS {
        let mut mine: Vec<u8> = Vec::new(); // relative, one per line
        let mut paths: Vec<Vec<u8>> = Vec::new(); // absolute
        let mut count = 0;
        for f in files.split(|&c| c == b'\n') {
            if !f.is_empty() && language_of_path(f) == l {
                mine.extend_from_slice(f);
                mine.push(b'\n');
                paths.push([&root[..], b"/", f].concat());
                count += 1;
            }
        }
        if count == 0 {
            continue;
        }
        let mut why: Vec<u8> = Vec::new();
        if !pat.compile(l, pattern, &mut why) {
            if !skipped.is_empty() {
                skipped.push(b',');
            }
            skipped.extend_from_slice(b"{\"language\":");
            json_string(&mut skipped, l);
            skipped.extend_from_slice(b",\"why\":");
            json_string(&mut skipped, &why);
            skipped.push(b'}');
            continue;
        }
        searched += count;
        let rels = split(&mine, b'\n');
        // Per file, once: its text, whether it is stale, and its symbols'
        // bodies, to name the symbol each match sits in.
        let refs: Vec<&[u8]> = paths.iter().map(|p| &p[..]).collect();
        for (idx, matches) in pat.search_files(&refs).into_iter().enumerate() {
            if matches.is_empty() {
                continue;
            }
            let f = rels[idx];
            let mut text: Vec<u8> = Vec::new();
            sys::read_file(&[&root[..], b"/", f].concat(), &mut text);
            let stale_file = fr.is_stale(f);
            let mut spans: Vec<i64> = Vec::new(); // body_start, body_end, offset of its name in names
            let mut names: Vec<u8> = Vec::new();
            let st = db.prepare_or_die(b"SELECT body_start, body_end, name_path FROM symbols WHERE def_file = ?1 AND body_start IS NOT NULL");
            st.bind_text(1, f);
            while st.step_checked() {
                spans.push(st.col_int(0));
                spans.push(st.col_int(1));
                spans.push(names.len() as i64);
                names.extend_from_slice(&st.col_text(2));
                names.push(b'\n');
            }
            drop(st);
            for m in matches {
                n += 1;
                if !(n <= limit && m.end <= text.len() as i64) {
                    continue;
                }
                let (s0, e0, r, c) = (m.start, m.end, m.row, m.col);
                let mt = &text[s0 as usize..e0 as usize];
                if n > 1 {
                    body.push(b',');
                }
                body.extend_from_slice(b"{\"relative_path\":");
                json_string(&mut body, f);
                body.extend_from_slice(b",\"line\":");
                push_int(&mut body, r + 1);
                body.extend_from_slice(b",\"column\":");
                push_int(&mut body, c + 1);
                body.extend_from_slice(b",\"end_line\":");
                push_int(&mut body, r + count_newlines(mt) + 1);
                body.extend_from_slice(b",\"text\":");
                json_string(&mut body, first_line(mt));
                body.extend_from_slice(b",\"captures\":{");
                let mut k = 0;
                for one in m.captures.split(|&c| c == 0x1e) {
                    let sep = find(one, b"\x1f");
                    if sep >= 0 {
                        if k > 0 {
                            body.push(b',');
                        }
                        k += 1;
                        json_string(&mut body, &one[..sep as usize]);
                        body.push(b':');
                        json_string(&mut body, first_line(&one[sep as usize + 1..]));
                    }
                }
                body.push(b'}');
                // The innermost body holding the line (on a tie, the later start).
                let mut best: i64 = -1;
                let mut j = 0;
                while j + 3 <= spans.len() {
                    let b = best as usize;
                    if spans[j] <= r
                        && spans[j + 1] >= r
                        && (best < 0
                            || spans[j + 1] - spans[j] < spans[b + 1] - spans[b]
                            || (spans[j + 1] - spans[j] == spans[b + 1] - spans[b] && spans[j] > spans[b]))
                    {
                        best = j as i64;
                    }
                    j += 3;
                }
                if best >= 0 {
                    let at = spans[best as usize + 2] as usize;
                    let nl = at + find(&names[at..], b"\n") as usize;
                    body.extend_from_slice(b",\"in_symbol\":");
                    json_string(&mut body, &names[at..nl]);
                }
                if stale_file {
                    body.extend_from_slice(b",\"stale\":true");
                }
                body.push(b'}');
            }
        }
    }
    out.extend_from_slice(b"{\"pattern\":");
    json_string(out, pattern);
    out.extend_from_slice(b",\"matches\":[");
    out.extend_from_slice(&body);
    out.extend_from_slice(b"],\"count\":");
    push_int(out, n);
    out.extend_from_slice(b",\"files_searched\":");
    push_int(out, searched);
    if n > limit {
        out.extend_from_slice(b",\"truncated\":true");
    }
    if !skipped.is_empty() {
        out.extend_from_slice(b",\"pattern_does_not_parse_in\":[");
        out.extend_from_slice(&skipped);
        out.push(b']');
    }
    out.push(b'}');
    true
}

struct Cut {
    start: usize,
    end: usize,
}

fn for_each_structural_match<F>(
    fr: &Fresh,
    root: &[u8],
    pattern: &[u8],
    lang: &[u8],
    rel: &[u8],
    skipped: &mut Vec<u8>,
    searched: &mut i64,
    mut cb: F,
) where
    F: FnMut(&[u8], &[u8], crate::treesitter::Match),
{
    let files = structural_files(fr, root, rel, lang);
    let mut pat = Pattern::default();
    skipped.clear();
    *searched = 0;
    for l in STRUCT_LANGS {
        let mut mine: Vec<u8> = Vec::new();
        let mut paths: Vec<Vec<u8>> = Vec::new();
        let mut count = 0;
        for f in files.split(|&c| c == b'\n') {
            if !f.is_empty() && language_of_path(f) == l {
                mine.extend_from_slice(f);
                mine.push(b'\n');
                paths.push([root, b"/", f].concat());
                count += 1;
            }
        }
        if count == 0 {
            continue;
        }
        let mut why: Vec<u8> = Vec::new();
        if !pat.compile(l, pattern, &mut why) {
            if !skipped.is_empty() {
                skipped.push(b',');
            }
            skipped.extend_from_slice(b"{\"language\":");
            json_string(skipped, l);
            skipped.extend_from_slice(b",\"why\":");
            json_string(skipped, &why);
            skipped.push(b'}');
            continue;
        }
        *searched += count;
        let rels = split(&mine, b'\n');
        let refs: Vec<&[u8]> = paths.iter().map(|p| &p[..]).collect();
        for (idx, matches) in pat.search_files(&refs).into_iter().enumerate() {
            if matches.is_empty() {
                continue;
            }
            let f = rels[idx];
            let mut text: Vec<u8> = Vec::new();
            sys::read_file(&[root, b"/", f].concat(), &mut text);
            for m in matches {
                cb(f, &text, m);
            }
        }
    }
}

fn flush_rewrite_file(
    db: &Db,
    root: &[u8],
    cur: &[u8],
    cur_text: &[u8],
    cuts: &[Cut],
    repl: &[u8],
    repl_at: &[usize],
    apply: bool,
    nstale: i64,
    files_written: &mut i64,
    write_failed: &mut Vec<u8>,
) {
    if cur.is_empty() || cuts.is_empty() {
        return;
    }
    if apply && nstale == 0 {
        let mut updated: Vec<u8> = Vec::new();
        let mut at = 0usize;
        for (k, c) in cuts.iter().enumerate() {
            updated.extend_from_slice(&cur_text[at..c.start]);
            let a = repl_at[k];
            let b = if k + 1 < repl_at.len() { repl_at[k + 1] } else { repl.len() };
            updated.extend_from_slice(&repl[a..b]);
            at = c.end;
        }
        updated.extend_from_slice(&cur_text[at..]);
        let path = [root, b"/", cur].concat();
        let inside = cur.first() != Some(&b'/')
            && !cur.split(|&c| c == b'/').any(|part| part == b"..")
            && sys::realpath(root)
                .zip(sys::realpath(&path))
                .is_some_and(|(canon_root, canon_target)| {
                    crate::serve_repo::map_covers(&canon_root, &canon_target)
                });
        if inside && sys::write_file_atomic(&path, &updated) {
            let mut k = cuts.len();
            while k > 0 {
                k -= 1;
                let c = &cuts[k];
                let a = repl_at[k];
                let b = if k + 1 < repl_at.len() { repl_at[k + 1] } else { repl.len() };
                let sl = count_newlines(&cur_text[..c.start]);
                let sc = col_of(cur_text, c.start as i64);
                let (nel, nec) = end_of(sl, sc, &repl[a..b]);
                shift_span(
                    db,
                    cur,
                    sl,
                    sc,
                    count_newlines(&cur_text[..c.end]),
                    col_of(cur_text, c.end as i64),
                    nel,
                    nec,
                    -1,
                );
            }
            mark_edited(db, cur, &path);
            *files_written += 1;
        } else {
            if !write_failed.is_empty() {
                write_failed.push(b',');
            }
            json_string(write_failed, cur);
        }
    }
}

pub fn rewrite_pattern(
    db: &Db,
    fr: &Fresh,
    pattern: &[u8],
    rewrite: &[u8],
    lang: &[u8],
    rel: &[u8],
    apply: bool,
    out: &mut Vec<u8>,
) -> bool {
    if pattern.is_empty() {
        out.extend_from_slice(b"pattern is required");
        return false;
    }
    let mut root = meta_value(db, b"root");
    if root.is_empty() {
        out.extend_from_slice(b"the map does not record its repo; rebuild it with swan map");
        return false;
    }
    if root[root.len() - 1] == b'/' {
        root.pop();
    }
    if !valid_rel_in_repo(&root, rel) {
        out.extend_from_slice(b"relative_path must stay inside the repository");
        return false;
    }

    let mut skipped: Vec<u8> = Vec::new();
    let mut searched = 0i64;
    let mut plan: Vec<u8> = Vec::new();
    let mut n = 0i64;
    let mut stale: Vec<u8> = Vec::new();
    let mut nstale = 0i64;
    let mut last_end = 0usize;
    let mut cur: Vec<u8> = Vec::new();

    for_each_structural_match(fr, &root, pattern, lang, rel, &mut skipped, &mut searched, |f, text, m| {
        if f != cur.as_slice() {
            if fr.is_stale(f) {
                if nstale > 0 {
                    stale.push(b',');
                }
                nstale += 1;
                json_string(&mut stale, f);
            }
            cur = f.to_vec();
            last_end = 0;
        }
        if (m.start as usize) < last_end || (m.end as usize) > text.len() {
            return;
        }
        last_end = m.end as usize;
        n += 1;
        let mut after: Vec<u8> = Vec::new();
        fill_template(rewrite, &m.captures, &mut after);
        if n > 1 {
            plan.push(b',');
        }
        plan.extend_from_slice(b"{\"relative_path\":");
        json_string(&mut plan, f);
        plan.extend_from_slice(b",\"line\":");
        push_int(&mut plan, m.row + 1);
        plan.extend_from_slice(b",\"column\":");
        push_int(&mut plan, m.col + 1);
        plan.extend_from_slice(b",\"before\":");
        json_string(&mut plan, &text[m.start as usize..m.end as usize]);
        plan.extend_from_slice(b",\"after\":");
        json_string(&mut plan, &after);
        plan.push(b'}');
    });

    out.extend_from_slice(b"{\"pattern\":");
    json_string(out, pattern);
    out.extend_from_slice(b",\"rewrite\":");
    json_string(out, rewrite);
    out.extend_from_slice(b",\"edits\":[");
    out.extend_from_slice(&plan);
    out.extend_from_slice(b"],\"count\":");
    push_int(out, n);
    out.extend_from_slice(b",\"files_searched\":");
    push_int(out, searched);
    out.extend_from_slice(b",\"stale_files\":[");
    out.extend_from_slice(&stale);
    out.push(b']');
    if !skipped.is_empty() {
        out.extend_from_slice(b",\"pattern_does_not_parse_in\":[");
        out.extend_from_slice(&skipped);
        out.push(b']');
    }
    if !apply || n == 0 {
        out.extend_from_slice(b",\"applied\":false}");
        return true;
    }
    if nstale > 0 {
        out.extend_from_slice(
            b",\"applied\":false,\"refused\":\"some files changed since the map was built; refresh first.\"}",
        );
        return false;
    }

    cur.clear();
    let mut cur_text: Vec<u8> = Vec::new();
    let mut cuts: Vec<Cut> = Vec::new();
    let mut repl: Vec<u8> = Vec::new();
    let mut repl_at: Vec<usize> = Vec::new();
    let mut files_written = 0i64;
    let mut write_failed: Vec<u8> = Vec::new();

    for_each_structural_match(fr, &root, pattern, lang, rel, &mut skipped, &mut searched, |f, text, m| {
        if f != cur.as_slice() {
            flush_rewrite_file(
                db,
                &root,
                &cur,
                &cur_text,
                &cuts,
                &repl,
                &repl_at,
                apply,
                nstale,
                &mut files_written,
                &mut write_failed,
            );
            cuts.clear();
            repl.clear();
            repl_at.clear();
            cur = f.to_vec();
            cur_text = text.to_vec();
        }
        let s = m.start as usize;
        let e = m.end as usize;
        if e > cur_text.len() || (!cuts.is_empty() && s < cuts[cuts.len() - 1].end) {
            return;
        }
        cuts.push(Cut { start: s, end: e });
        repl_at.push(repl.len());
        fill_template(rewrite, &m.captures, &mut repl);
    });
    flush_rewrite_file(
        db,
        &root,
        &cur,
        &cur_text,
        &cuts,
        &repl,
        &repl_at,
        apply,
        nstale,
        &mut files_written,
        &mut write_failed,
    );

    out.extend_from_slice(b",\"applied\":true,\"files_written\":");
    push_int(out, files_written);
    if !write_failed.is_empty() {
        out.extend_from_slice(b",\"write_failed\":[");
        out.extend_from_slice(&write_failed);
        out.push(b']');
    }
    out.extend_from_slice(b",\"note\":\"rewritten files are stale in the map until update_map\"}");
    write_failed.is_empty()
}
