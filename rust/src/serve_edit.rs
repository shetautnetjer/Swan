// Atomic batch editing with Spread-Wings touches planning and rollback of both
// the SQLite map and disk files on failure. Carried over from src/serve.goose.

use serde_json::Value;

use crate::db::Db;
use crate::edit::{edit_symbol, mark_edited, rename_symbol, resolve_target, EditMode};
use crate::fresh::Fresh;
use crate::query::meta_value;
use crate::structural::rewrite_pattern;
use crate::sys;
use crate::util::{json_string, push_int};
use crate::wings::wings_report;

fn arg_bytes<'a>(v: &'a Value, key: &str) -> &'a [u8] {
    v.get(key).and_then(Value::as_str).unwrap_or("").as_bytes()
}

fn snapshot_file(
    root: &[u8],
    rel: &[u8],
    snap_names: &mut Vec<Vec<u8>>,
    snap_texts: &mut Vec<Vec<u8>>,
) {
    if rel.is_empty() || snap_names.iter().any(|n| n.as_slice() == rel) {
        return;
    }
    let path = [root, b"/", rel].concat();
    let mut text = Vec::new();
    if sys::read_file(&path, &mut text) {
        snap_names.push(rel.to_vec());
        snap_texts.push(text);
    }
}

fn collect_plan_files(plan: &[u8], out: &mut Vec<Vec<u8>>) {
    let Ok(v) = serde_json::from_slice::<Value>(plan) else {
        return;
    };
    for key in ["sites", "edits"] {
        if let Some(list) = v.get(key).and_then(Value::as_array) {
            for item in list {
                if let Some(f) = item.get("relative_path").and_then(Value::as_str) {
                    if !f.is_empty() {
                        out.push(f.as_bytes().to_vec());
                    }
                }
            }
        }
    }
}

pub fn edit_batch(db: &Db, fr: &Fresh, map_path: &[u8], args: &Value, out: &mut Vec<u8>) -> bool {
    let Some(edits) = args.get("edits").and_then(Value::as_array) else {
        out.extend_from_slice(
            b"edits is required: a list of {\"op\": ...} where op is rename_symbol, replace_symbol_body, insert_after_symbol, insert_before_symbol or rewrite_pattern, each with that tool's own arguments",
        );
        return false;
    };
    let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
    let mut root = meta_value(db, b"root");
    if !root.is_empty() && root[root.len() - 1] == b'/' {
        root.pop();
    }

    let mut snap_names: Vec<Vec<u8>> = Vec::new();
    let mut snap_texts: Vec<Vec<u8>> = Vec::new();
    let mut results: Vec<u8> = Vec::new();
    let mut n = 0i64;
    let mut failed_at = 0i64;
    let mut asks: Vec<u8> = Vec::new();
    let mut planned: Vec<u8> = Vec::new();

    if apply {
        db.exec_or_die(b"SAVEPOINT swan_batch;");
    }

    for e in edits {
        if failed_at != 0 {
            break;
        }
        n += 1;
        let op = arg_bytes(e, "op");
        let rel = arg_bytes(e, "relative_path");
        let name_path = arg_bytes(e, "name_path");
        let mut sub: Vec<u8> = Vec::new();
        let mut ok = false;

        if op == b"rename_symbol" {
            let new_name = arg_bytes(e, "new_name");
            if apply {
                let mut plan = Vec::new();
                rename_symbol(db, fr, name_path, rel, new_name, false, &mut plan);
                let mut files = Vec::new();
                collect_plan_files(&plan, &mut files);
                for f in files {
                    snapshot_file(&root, &f, &mut snap_names, &mut snap_texts);
                }
            }
            ok = rename_symbol(db, fr, name_path, rel, new_name, apply, &mut sub);
        } else if op == b"rewrite_pattern" {
            let pat = arg_bytes(e, "pattern");
            let rw = arg_bytes(e, "rewrite");
            let lang = arg_bytes(e, "language");
            if apply {
                let mut plan = Vec::new();
                rewrite_pattern(db, fr, pat, rw, lang, rel, false, &mut plan);
                let mut files = Vec::new();
                collect_plan_files(&plan, &mut files);
                for f in files {
                    snapshot_file(&root, &f, &mut snap_names, &mut snap_texts);
                }
            }
            ok = rewrite_pattern(db, fr, pat, rw, lang, rel, apply, &mut sub);
        } else if op == b"replace_symbol_body"
            || op == b"insert_after_symbol"
            || op == b"insert_before_symbol"
        {
            let mode = if op == b"replace_symbol_body" {
                EditMode::Replace
            } else if op == b"insert_after_symbol" {
                EditMode::After
            } else {
                EditMode::Before
            };
            if apply {
                snapshot_file(&root, rel, &mut snap_names, &mut snap_texts);
                ok = edit_symbol(db, fr, mode, name_path, rel, arg_bytes(e, "body"), &mut sub);
            } else {
                let mut terr = Vec::new();
                let t = resolve_target(db, name_path, rel, &mut terr);
                if t.id < 0 {
                    sub.extend_from_slice(&terr);
                } else if fr.is_stale(rel) {
                    sub.extend_from_slice(rel);
                    sub.extend_from_slice(b" changed since the map was built; refresh the map first");
                } else {
                    sub.extend_from_slice(b"{\"target\":");
                    json_string(&mut sub, name_path);
                    sub.extend_from_slice(b",\"relative_path\":");
                    json_string(&mut sub, rel);
                    sub.push(b'}');
                    ok = true;
                }
            }
        } else {
            sub.extend_from_slice(b"unknown op '");
            sub.extend_from_slice(op);
            sub.extend_from_slice(
                b"': use rename_symbol, replace_symbol_body, insert_after_symbol, insert_before_symbol or rewrite_pattern",
            );
        }

        if !apply && ok {
            if op == b"rename_symbol" || op == b"replace_symbol_body" {
                push_int(&mut asks, n);
                asks.push(0x1f);
                asks.extend_from_slice(name_path);
                asks.push(0x1f);
                asks.extend_from_slice(rel);
                asks.push(0x1e);
            }
            if op == b"rename_symbol" || op == b"rewrite_pattern" {
                let mut files = Vec::new();
                collect_plan_files(&sub, &mut files);
                for f in files {
                    planned.extend_from_slice(&f);
                    planned.push(b'\n');
                }
            } else if !rel.is_empty() {
                planned.extend_from_slice(rel);
                planned.push(b'\n');
            }
        }
        if apply && ok && sub.windows(b"\"applied\":false".len()).any(|w| w == b"\"applied\":false") {
            ok = false;
        }
        if !ok && apply {
            failed_at = n;
        }
        if !results.is_empty() {
            results.push(b',');
        }
        results.extend_from_slice(b"{\"op\":");
        json_string(&mut results, op);
        results.extend_from_slice(b",\"ok\":");
        results.extend_from_slice(if ok { b"true" } else { b"false" });
        results.extend_from_slice(b",\"result\":");
        if sub.first() == Some(&b'{') {
            results.extend_from_slice(&sub);
        } else {
            json_string(&mut results, &sub);
        }
        results.push(b'}');
    }

    let mut files_json: Vec<u8> = Vec::new();
    for (i, f) in snap_names.iter().enumerate() {
        if i > 0 {
            files_json.push(b',');
        }
        json_string(&mut files_json, f);
    }

    if !apply {
        let mut touches: Vec<u8> = Vec::new();
        wings_report(db, map_path, &root, &asks, &planned, &mut touches);
        out.extend_from_slice(b"{\"applied\":false,\"edits\":[");
        out.extend_from_slice(&results);
        out.extend_from_slice(b"],\"touches\":");
        out.extend_from_slice(&touches);
        out.extend_from_slice(
            b",\"note\":\"each edit is planned against the code as it is now; with apply they run in this order, all or nothing\"}",
        );
        return true;
    }

    if failed_at == 0 {
        db.exec_or_die(b"RELEASE swan_batch;");
        out.extend_from_slice(b"{\"applied\":true,\"edits\":[");
        out.extend_from_slice(&results);
        out.extend_from_slice(b"],\"files_written\":[");
        out.extend_from_slice(&files_json);
        out.extend_from_slice(b"],\"next\":\"update_map, then get_diagnostics or run_tests for these files\"}");
        return true;
    }

    db.exec_or_die(b"ROLLBACK TO swan_batch; RELEASE swan_batch;");
    let mut restored = 0i64;
    for (f, was) in snap_names.iter().zip(snap_texts.iter()) {
        let path = [root.as_slice(), b"/", f.as_slice()].concat();
        let mut now = Vec::new();
        if !sys::read_file(&path, &mut now) || now.as_slice() != was.as_slice() {
            if sys::write_file_atomic(&path, was) {
                mark_edited(db, f, &path);
                restored += 1;
            }
        }
    }
    out.extend_from_slice(b"{\"applied\":false,\"failed_at\":");
    push_int(out, failed_at);
    out.extend_from_slice(b",\"rolled_back\":true,\"files_restored\":");
    push_int(out, restored);
    out.extend_from_slice(b",\"edits\":[");
    out.extend_from_slice(&results);
    out.extend_from_slice(b"]}");
    false
}
