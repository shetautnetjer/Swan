// `swan check`: the repo's own compilers and linters, their output parsed
// into diagnostics rows for the map.
//
// Carried over from src/checkers.goose.

use std::collections::HashSet;
use std::time::Instant;

use serde_json::Value;

use crate::diag::diagnostics_main;
use crate::modules::{mod_ctx, module_langs, parse_github, run_module};
use crate::pipeline::{
    build_trusted, child_env, detect, java_home, untrusted_note, write_compdb,
};
use crate::run::{run_step, swan_home};
use crate::sys;
use crate::util::{die, ends_with, find, parse_int, push_int, split, trim};
use crate::walk::Walk;

fn abs_path(p: &[u8]) -> Vec<u8> {
    match sys::realpath(p) {
        Some(o) => o,
        None => die(&[&b"swan: no such path: "[..], p].concat()),
    }
}

fn put_field(row: &mut Vec<u8>, s: &[u8]) {
    for &c in s {
        row.push(if c == b'\t' || c == b'\n' || c == b'\r' { b' ' } else { c });
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn put_row(
    rows: &mut Vec<u8>,
    file: &[u8],
    l: i64,
    c: i64,
    el: i64,
    ec: i64,
    sev: &[u8],
    source: &[u8],
    code: &[u8],
    msg: &[u8],
) {
    put_field(rows, file);
    rows.push(b'\t');
    push_int(rows, l);
    rows.push(b'\t');
    push_int(rows, c);
    rows.push(b'\t');
    push_int(rows, el);
    rows.push(b'\t');
    push_int(rows, ec);
    rows.push(b'\t');
    put_field(rows, sev);
    rows.push(b'\t');
    put_field(rows, source);
    rows.push(b'\t');
    put_field(rows, code);
    rows.push(b'\t');
    put_field(rows, if msg.len() > 500 { &msg[..500] } else { msg });
    rows.push(b'\n');
}

pub(crate) fn relative_to<'a>(repo: &[u8], file: &'a [u8]) -> &'a [u8] {
    if file.starts_with(repo) && file.len() > repo.len() && file[repo.len()] == b'/' {
        return &file[repo.len() + 1..];
    }
    file
}

/// `tsc --pretty false`: `file(line,col): error TS2554: message`
pub(crate) fn parse_tsc(text: &[u8], rows: &mut Vec<u8>) -> i64 {
    let mut n = 0;
    for line in text.split(|&c| c == b'\n') {
        let lp = find(line, b"(");
        let rp = find(line, b"): ");
        if lp <= 0 || rp <= lp {
            continue;
        }
        let coords = split(&line[lp as usize + 1..rp as usize], b',');
        if coords.len() != 2 {
            continue;
        }
        let (Some(ln), Some(cn)) = (parse_int(coords[0]), parse_int(coords[1])) else {
            continue;
        };
        let rest = &line[rp as usize + 3..];
        let sp = find(rest, b" ");
        let colon = find(rest, b": ");
        if sp <= 0 || colon <= sp {
            continue;
        }
        let sev = &rest[..sp as usize];
        let sev_out = if sev == b"message" { &b"info"[..] } else { sev };
        put_row(
            rows,
            &line[..lp as usize],
            ln - 1,
            cn - 1,
            ln - 1,
            cn - 1,
            sev_out,
            b"tsc",
            &rest[sp as usize + 1..colon as usize],
            &rest[colon as usize + 2..],
        );
        n += 1;
    }
    n
}

/// `cargo check --message-format=json`: one JSON object per line.
pub(crate) fn parse_cargo(text: &[u8], repo: &[u8], rows: &mut Vec<u8>, source: &[u8]) -> i64 {
    let mut n = 0;
    for line in text.split(|&c| c == b'\n') {
        if !line.starts_with(b"{") {
            continue;
        }
        let Ok(root) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if root.get("reason").and_then(Value::as_str) != Some("compiler-message") {
            continue;
        }
        let Some(msg) = root.get("message") else {
            continue;
        };
        let Some(level) = msg.get("level").and_then(Value::as_str) else {
            continue;
        };
        if level != "error" && level != "warning" {
            continue;
        }
        let text_ = msg.get("message").and_then(Value::as_str).unwrap_or("");
        let code = msg
            .get("code")
            .and_then(|c| c.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(spans) = msg.get("spans").and_then(Value::as_array) else {
            continue;
        };
        for sp in spans {
            if sp.get("is_primary").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let Some(file) = sp.get("file_name").and_then(Value::as_str) else {
                continue;
            };
            let (Some(ls), Some(cs), Some(le), Some(ce)) = (
                sp.get("line_start").and_then(Value::as_i64),
                sp.get("column_start").and_then(Value::as_i64),
                sp.get("line_end").and_then(Value::as_i64),
                sp.get("column_end").and_then(Value::as_i64),
            ) else {
                continue;
            };
            let file_b = file.as_bytes();
            if !file_b.starts_with(b"/") || file_b.starts_with(repo) {
                put_row(
                    rows,
                    relative_to(repo, file_b),
                    ls - 1,
                    cs - 1,
                    le - 1,
                    ce - 1,
                    level.as_bytes(),
                    source,
                    code.as_bytes(),
                    text_.as_bytes(),
                );
                n += 1;
            }
        }
    }
    n
}

/// `pyright --outputjson`: `generalDiagnostics` with absolute paths.
pub(crate) fn parse_pyright(text: &[u8], repo: &[u8], rows: &mut Vec<u8>) -> i64 {
    let start = find(text, b"{");
    if start < 0 {
        return 0;
    }
    let root: Value = match serde_json::from_slice(&text[start as usize..]) {
        Ok(v) => v,
        Err(e) => {
            sys::write_stderr(format!("pyright output: {e}\n").as_bytes());
            return 0;
        }
    };
    let Some(list) = root.get("generalDiagnostics").and_then(Value::as_array) else {
        return 0;
    };
    let mut n = 0;
    for d in list {
        let Some(file) = d.get("file").and_then(Value::as_str) else {
            continue;
        };
        let Some(sev) = d.get("severity").and_then(Value::as_str) else {
            continue;
        };
        let msg = d.get("message").and_then(Value::as_str).unwrap_or("");
        let rule = d.get("rule").and_then(Value::as_str).unwrap_or("");
        let Some(range) = d.get("range") else {
            continue;
        };
        let (Some(ls), Some(cs), Some(le), Some(ce)) = (
            range.get("start").and_then(|s| s.get("line")).and_then(Value::as_i64),
            range.get("start").and_then(|s| s.get("character")).and_then(Value::as_i64),
            range.get("end").and_then(|s| s.get("line")).and_then(Value::as_i64),
            range.get("end").and_then(|s| s.get("character")).and_then(Value::as_i64),
        ) else {
            continue;
        };
        let sev_out = if sev == "information" { "info" } else { sev };
        put_row(
            rows,
            relative_to(repo, file.as_bytes()),
            ls,
            cs,
            le,
            ce,
            sev_out.as_bytes(),
            b"pyright",
            rule.as_bytes(),
            msg.as_bytes(),
        );
        n += 1;
    }
    n
}

/// `javac`: `path:line: error: message`, then the source line, then a caret
/// under the column.
pub(crate) fn parse_javac(text: &[u8], repo: &[u8], rows: &mut Vec<u8>) -> i64 {
    let lines = split(text, b'\n');
    let mut n = 0;
    for (i, &line) in lines.iter().enumerate() {
        let j = find(line, b".java:");
        if j <= 0 {
            continue;
        }
        let rest = &line[j as usize + 6..];
        let colon = find(rest, b": ");
        if colon <= 0 {
            continue;
        }
        let Some(ln) = parse_int(&rest[..colon as usize]) else {
            continue;
        };
        let tail = &rest[colon as usize + 2..];
        let sev_end = find(tail, b": ");
        if sev_end <= 0 {
            continue;
        }
        let sev = &tail[..sev_end as usize];
        if sev != b"error" && sev != b"warning" {
            continue;
        }
        let mut col = 0;
        if i + 2 < lines.len() {
            let caret = find(lines[i + 2], b"^");
            if caret >= 0 {
                col = caret;
            }
        }
        put_row(
            rows,
            relative_to(repo, &line[..j as usize + 5]),
            ln - 1,
            col,
            ln - 1,
            col,
            sev,
            b"javac",
            b"",
            &tail[sev_end as usize + 2..],
        );
        n += 1;
    }
    n
}

/// `clang`: `path:line:col: error: message` (repeats dropped).
pub(crate) fn parse_clang(text: &[u8], repo: &[u8], rows: &mut Vec<u8>) -> i64 {
    let mut n = 0;
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    for line in text.split(|&c| c == b'\n') {
        if !line.starts_with(b"/") || seen.contains(line) {
            continue;
        }
        let parts = split(line, b':');
        if parts.len() < 5 {
            continue;
        }
        let (Some(ln), Some(cn)) = (parse_int(parts[1]), parse_int(parts[2])) else {
            continue;
        };
        let sev = trim(parts[3]);
        if sev != b"error" && sev != b"warning" && sev != b"fatal error" {
            continue;
        }
        seen.insert(line.to_vec());
        let needle = [parts[3], b":"].concat();
        let msg_at = find(line, &needle) as usize + parts[3].len() + 1;
        let sev_out = if sev == b"warning" { &b"warning"[..] } else { b"error" };
        put_row(
            rows,
            relative_to(repo, parts[0]),
            ln - 1,
            cn - 1,
            ln - 1,
            cn - 1,
            sev_out,
            b"clang",
            b"",
            trim(&line[msg_at..]),
        );
        n += 1;
    }
    n
}

fn cargo_finished(output: &[u8]) -> bool {
    find(output, b"\"reason\":\"build-finished\"") >= 0
}

fn record_checked(
    not_run: &mut Vec<u8>,
    name: &str,
    code: i32,
    found: i64,
    finished: bool,
) -> bool {
    let broke = code < 0 || code == 126 || code == 127 || code >= 128 || (code != 0 && !finished);
    if !(broke || (code != 0 && found == 0)) {
        return true;
    }
    let why = if code == -2 {
        " (timed out)".to_string()
    } else if broke {
        format!(" (exit {code})")
    } else {
        format!(" (exit {code} and no findings)")
    };
    not_run.extend_from_slice(format!(" {name}{why}").as_bytes());
    false
}

pub fn check_main(repo_arg: &[u8], out_arg: &[u8], report: &mut Vec<u8>) -> bool {
    let repo = abs_path(repo_arg);
    let out = abs_path(out_arg);
    let db = [&out[..], b"/swan.db"].concat();
    if !sys::file_exists(&db) {
        report.extend_from_slice(&[&b"no map at "[..], &db, b"; run swan map first"].concat());
        return false;
    }
    let home = swan_home();
    let bin = [&home[..], b"/tools/node_modules/.bin/"].concat();
    let mut walk = Walk::default();
    walk.load(&repo, &out);
    let mut l = detect(&walk, &repo);
    let mut rows: Vec<u8> = Vec::new();
    let mut ran: Vec<u8> = Vec::new();
    let trusted = build_trusted(&repo);
    if !trusted {
        l.venv.clear(); // the repo's virtualenv is its own code (see map_main)
    }
    let mut skipped: Vec<u8> = Vec::new();
    let mut not_run: Vec<u8> = Vec::new();

    if l.tsconfig {
        let tsc = [&bin[..], b"tsc"].concat();
        let argv: [&[u8]; 6] = [&tsc, b"--noEmit", b"--pretty", b"false", b"-p", &repo];
        let env_owned = child_env(&l, &[], b"");
        let env: Vec<&[u8]> = env_owned.iter().map(|e| e.as_slice()).collect();
        let mut o = Vec::new();
        let code = run_step(b"tsc", &argv, &repo, &env, 1800000, &mut o);
        let n = parse_tsc(&o, &mut rows);
        if record_checked(&mut not_run, "tsc", code, n, true) {
            ran.extend_from_slice(format!(" tsc:{n}").as_bytes());
        }
    }

    if l.cargo && !trusted {
        skipped.extend_from_slice(b" cargo check and clippy (Rust build scripts, proc macros)");
    } else if l.cargo {
        let argv: [&[u8]; 7] = [
            b"cargo",
            b"check",
            b"--workspace",
            b"--all-targets",
            b"--message-format=json",
            b"--keep-going",
            b"--quiet",
        ];
        let extra = [&b"CARGO_TARGET_DIR="[..], &out, b"/cargo-target"].concat();
        let env_owned = child_env(&l, &[&extra], b"");
        let env: Vec<&[u8]> = env_owned.iter().map(|e| e.as_slice()).collect();
        let mut o = Vec::new();
        let code = run_step(b"cargo check", &argv, &repo, &env, 3600000, &mut o);
        let n = parse_cargo(&o, &repo, &mut rows, b"cargo");
        if record_checked(&mut not_run, "cargo", code, n, cargo_finished(&o)) {
            ran.extend_from_slice(format!(" cargo:{n}").as_bytes());
        }
    }

    if l.py {
        let env_owned = child_env(&l, &[], b"");
        let env: Vec<&[u8]> = env_owned.iter().map(|e| e.as_slice()).collect();
        let mut py = Vec::new();
        if !l.venv.is_empty() {
            py.extend_from_slice(&l.venv);
            py.extend_from_slice(b"/bin/python");
        } else {
            let which: [&[u8]; 3] = [b"python3", b"-c", b"import sys; print(sys.executable, end='')"];
            let mut e = Vec::new();
            sys::run(&which, &repo, &env, 30000, &mut py, &mut e);
        }
        let pyright = [&bin[..], b"pyright"].concat();
        let argv: [&[u8]; 4] = [&pyright, b"--outputjson", b"--pythonpath", &py];
        let mut o = Vec::new();
        let code = run_step(b"pyright", &argv, &repo, &env, 3600000, &mut o);
        let n = parse_pyright(&o, &repo, &mut rows);
        if record_checked(&mut not_run, "pyright", code, n, true) {
            ran.extend_from_slice(format!(" pyright:{n}").as_bytes());
        }
    }

    if l.java && !l.maven && !l.gradle {
        let mut files = Vec::new();
        walk.each_file(&repo, |full, name| {
            if ends_with(name, b".java") {
                files.extend_from_slice(full);
                files.push(b'\n');
            }
        });
        let files_txt = [&out[..], b"/javac-files.txt"].concat();
        sys::write_file(&files_txt, &files);
        let jh = java_home(&home);
        let javac = if !jh.is_empty() {
            [&jh[..], b"/bin/javac"].concat()
        } else {
            b"javac".to_vec()
        };
        let classes = [&out[..], b"/javac-classes"].concat();
        let at_files = [&b"@"[..], &files_txt].concat();
        let argv: [&[u8]; 9] = [
            &javac,
            b"-d",
            &classes,
            b"-encoding",
            b"UTF-8",
            b"-proc:none",
            b"-Xmaxerrs",
            b"100000",
            &at_files,
        ];
        let env_owned = child_env(&l, &[], b"");
        let env: Vec<&[u8]> = env_owned.iter().map(|e| e.as_slice()).collect();
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let t0 = Instant::now();
        let code = sys::run(&argv, &repo, &env, 1800000, &mut o, &mut e);
        let ms = (t0.elapsed().as_secs_f64() * 1000.0) as i64;
        sys::write_stderr(format!("javac: {ms} ms\n").as_bytes());
        let n = parse_javac(&e, &repo, &mut rows);
        if record_checked(&mut not_run, "javac", code, n, true) {
            ran.extend_from_slice(format!(" javac:{n}").as_bytes());
        }
    } else if l.java {
        ran.extend_from_slice(b" javac: skipped (Maven/Gradle repo; its build tool is not run yet)");
    }

    if l.c || l.cuda {
        let root_compdb = [&repo[..], b"/compile_commands.json"].concat();
        let build_compdb = [&repo[..], b"/build/compile_commands.json"].concat();
        let compdb = if sys::file_exists(&root_compdb) {
            root_compdb
        } else if sys::file_exists(&build_compdb) {
            build_compdb
        } else {
            let p = [&out[..], b"/compile_commands.json"].concat();
            write_compdb(&walk, &repo, &home, &p);
            p
        };
        let scip_clang = [&home[..], b"/.tools/scip-clang/scip-clang"].concat();
        let compdb_arg = [&b"--compdb-path="[..], &compdb].concat();
        let out_arg = [&b"--index-output-path="[..], &out, b"/check-cxx.scip"].concat();
        let argv: [&[u8]; 4] = [&scip_clang, b"--show-compiler-diagnostics", &compdb_arg, &out_arg];
        let env_owned = child_env(&l, &[], b"");
        let env: Vec<&[u8]> = env_owned.iter().map(|e| e.as_slice()).collect();
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let t0 = Instant::now();
        let code = sys::run(&argv, &repo, &env, 3600000, &mut o, &mut e);
        let ms = (t0.elapsed().as_secs_f64() * 1000.0) as i64;
        sys::write_stderr(format!("clang (via scip-clang): {ms} ms\n").as_bytes());
        let n = parse_clang(&e, &repo, &mut rows);
        if record_checked(&mut not_run, "clang", code, n, true) {
            ran.extend_from_slice(format!(" clang:{n}").as_bytes());
        }
    }

    // Linters, from tools/modules.json.
    let mc = mod_ctx(&repo, &out, &home, &l);
    let base_env = child_env(&l, &[], b"");
    for lang in module_langs(&l) {
        let (mut o, mut src, mut par) = (Vec::new(), Vec::new(), Vec::new());
        let code = run_module(&home, lang, "lint", &mc, &base_env, b"", &mut o, &mut src, &mut par);
        if code != -100 {
            let n = if par == b"github" {
                parse_github(&o, &repo, &src, &mut rows)
            } else if par == b"cargo" {
                parse_cargo(&o, &repo, &mut rows, &src)
            } else {
                0
            };
            let fin = par != b"cargo" || cargo_finished(&o);
            if record_checked(&mut not_run, lang, code, n, fin) {
                ran.push(b' ');
                ran.extend_from_slice(&src);
                ran.extend_from_slice(format!(":{n}").as_bytes());
            }
        }
    }

    if !not_run.is_empty() {
        report.extend_from_slice(b"could not check:");
        report.extend_from_slice(&not_run);
        report.extend_from_slice(b"; the saved diagnostics are unchanged");
        if !ran.is_empty() {
            report.extend_from_slice(b" (ran");
            report.extend_from_slice(&ran);
            report.push(b')');
        }
        return false;
    }

    if !skipped.is_empty() {
        report.extend_from_slice(&untrusted_note(&skipped, &repo));
        report.push(b'\n');
        // Rust went unchecked: its saved diagnostics stay as they were.
        let mut prev = Vec::new();
        sys::read_file(&[&out[..], b"/diagnostics.tsv"].concat(), &mut prev);
        for line in prev.split(|&c| c == b'\n') {
            let f = split(line, b'\t');
            if f.len() > 6 && (f[6] == b"cargo" || f[6] == b"clippy") {
                rows.extend_from_slice(line);
                rows.push(b'\n');
            }
        }
    }

    if ran.is_empty() {
        report.extend_from_slice(&[&b"no checker for the languages in "[..], &repo].concat());
        return false;
    }

    sys::write_file(&[&out[..], b"/diagnostics.tsv"].concat(), &rows);
    report.extend_from_slice(b"checked");
    report.extend_from_slice(&ran);
    report.push(b'\n');
    diagnostics_main(&out, &db, report);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tsc_extracts_zero_based_positions_and_severity() {
        let input = b"src/a.ts(10,5): error TS2554: Expected 2 arguments.\nsrc/b.ts(1,1): message TS6000: Info note\n";
        let mut rows = Vec::new();
        let n = parse_tsc(input, &mut rows);
        assert_eq!(n, 2);
        let text = String::from_utf8(rows).unwrap();
        assert_eq!(
            text,
            "src/a.ts\t9\t4\t9\t4\terror\ttsc\tTS2554\tExpected 2 arguments.\nsrc/b.ts\t0\t0\t0\t0\tinfo\ttsc\tTS6000\tInfo note\n"
        );
    }

    #[test]
    fn parse_cargo_and_build_finished_check() {
        let finished_msg = r#"{"reason":"compiler-message","message":{"level":"error","message":"mismatched types","code":{"code":"E0308"},"spans":[{"file_name":"src/lib.rs","is_primary":true,"line_start":3,"column_start":12,"line_end":3,"column_end":15}]}}
{"reason":"build-finished","success":false}
"#;
        let mut rows = Vec::new();
        let n = parse_cargo(finished_msg.as_bytes(), b"/repo", &mut rows, b"cargo");
        assert_eq!(n, 1);
        assert_eq!(
            String::from_utf8(rows).unwrap(),
            "src/lib.rs\t2\t11\t2\t14\terror\tcargo\tE0308\tmismatched types\n"
        );
        assert!(cargo_finished(finished_msg.as_bytes()));

        // Without build-finished and nonzero exit, record_checked must treat cargo as incomplete.
        let mut not_run = Vec::new();
        assert!(!record_checked(&mut not_run, "cargo", 101, 0, false));
        assert!(String::from_utf8(not_run).unwrap().contains("cargo (exit 101)"));
    }

    #[test]
    fn parse_pyright_relativizes_and_maps_information() {
        let input = br#"{"generalDiagnostics":[{"file":"/repo/app.py","severity":"information","message":"unused","rule":"reportUnusedVariable","range":{"start":{"line":4,"character":2},"end":{"line":4,"character":5}}}]}"#;
        let mut rows = Vec::new();
        let n = parse_pyright(input, b"/repo", &mut rows);
        assert_eq!(n, 1);
        assert_eq!(
            String::from_utf8(rows).unwrap(),
            "app.py\t4\t2\t4\t5\tinfo\tpyright\treportUnusedVariable\tunused\n"
        );
    }

    #[test]
    fn parse_javac_reads_caret_column() {
        let input = b"/repo/Main.java:7: error: ';' expected\n    int x = 1\n             ^\n";
        let mut rows = Vec::new();
        let n = parse_javac(input, b"/repo", &mut rows);
        assert_eq!(n, 1);
        assert_eq!(
            String::from_utf8(rows).unwrap(),
            "Main.java\t6\t13\t6\t13\terror\tjavac\t\t';' expected\n"
        );
    }

    #[test]
    fn parse_clang_deduplicates_repeats() {
        let input = b"/repo/a.cpp:4:9: error: use of undeclared identifier 'x'\n/repo/a.cpp:4:9: error: use of undeclared identifier 'x'\n/repo/a.cpp:8:1: warning: unused\n";
        let mut rows = Vec::new();
        let n = parse_clang(input, b"/repo", &mut rows);
        assert_eq!(n, 2);
        assert_eq!(
            String::from_utf8(rows).unwrap(),
            "a.cpp\t3\t8\t3\t8\terror\tclang\t\tuse of undeclared identifier 'x'\na.cpp\t7\t0\t7\t0\twarning\tclang\t\tunused\n"
        );
    }

    #[test]
    fn parse_github_extracts_annotations() {
        let input = b"::error title=F401,file=/repo/a.py,line=2,col=8,endLine=2,endColumn=11::`os` imported but unused\n";
        let mut rows = Vec::new();
        let n = parse_github(input, b"/repo", b"ruff", &mut rows);
        assert_eq!(n, 1);
        assert_eq!(
            String::from_utf8(rows).unwrap(),
            "a.py\t1\t7\t1\t7\terror\truff\tF401\t`os` imported but unused\n"
        );
    }
}
