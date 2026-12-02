// What tools/modules.json says of a language, for the map: which languages
// are mapped by asking a language server (swan lsp-index), which files are
// theirs, whether their server is here, and which server to start. The rest
// of that file (linters, formatters, test runners) comes with the commands
// that use it.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::checkers::{put_row, relative_to};
use crate::db::Db;
use crate::fresh::Fresh;
use crate::graph::{is_test_path, targets};
use crate::pipeline::{build_trusted, child_env, detect, python_of, untrusted_note, Langs};
use crate::run::swan_home;
use crate::rustproj::rust_std_source;
use crate::sys;
use crate::util::{die, ends_with, find, json_string, parse_int, push_int, push_replaced};
use crate::walk::Walk;

// A language's entry in tools/modules.json, as swan map reads it.
#[derive(Deserialize)]
pub struct Entry {
    /// A file is the language's when its name ends with one of these.
    #[serde(default, rename = "match")]
    matches: Vec<String>,
    #[serde(default)]
    map: Option<String>,
    #[serde(default)]
    lsp: Vec<Candidate>,
    /// The servers swan lsp-index starts for the map, in place of "lsp".
    #[serde(default)]
    map_lsp: Vec<Candidate>,
}

impl Entry {
    // What swan lsp-index chooses from: "map_lsp", else "lsp" when the entry
    // says "map": "lsp"; none for a language not mapped through a server.
    fn map_candidates(&self) -> &[Candidate] {
        if !self.map_lsp.is_empty() {
            &self.map_lsp
        } else if self.map.as_deref() == Some("lsp") {
            &self.lsp
        } else {
            &[]
        }
    }

    /// Whether a file of this name is the language's.
    pub fn holds(&self, name: &[u8]) -> bool {
        self.matches.iter().any(|m| ends_with(name, m.as_bytes()))
    }

    /// What of the first map server is not here, its program or one of
    /// its needs: then the language is not mapped through it.
    pub fn missing(&self, home: &[u8]) -> Option<Vec<u8>> {
        let c = self.map_candidates().first()?;
        c.cmd.iter().take(1).chain(&c.needs).map(|s| at_home(s, home)).find(|p| !sys::file_exists(p))
    }

    /// The map servers as written, for a job's fingerprint.
    pub fn map_text(&self) -> String {
        serde_json::to_string(self.map_candidates()).unwrap_or_default()
    }

    /// The size of each file the first map server needs, for a job's
    /// fingerprint: a server fetched again is another server.
    pub fn needs_identity(&self, home: &[u8]) -> Vec<u8> {
        let Some(c) = self.map_candidates().first() else { return Vec::new() };
        c.needs.iter().flat_map(|p| format!("{} ", sys::file_size(&at_home(p, home))).into_bytes()).collect()
    }
}

fn read_modules(home: &[u8]) -> Result<Map<String, Value>, Vec<u8>> {
    let mut text = Vec::new();
    if !sys::read_file(&[home, b"/tools/modules.json"].concat(), &mut text) {
        return Err(b"tools/modules.json is missing".to_vec());
    }
    match serde_json::from_slice(&text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(b"tools/modules.json: not an object".to_vec()),
        Err(e) => Err(format!("tools/modules.json: {e}").into_bytes()),
    }
}

fn entry_of(lang: &str, v: &Value) -> Result<Entry, Vec<u8>> {
    Entry::deserialize(v).map_err(|e| format!("tools/modules.json, {lang}: {e}").into_bytes())
}

// The languages swan map maps with swan lsp-index, by name. A file that
// cannot be read, or an entry that cannot, names no language.
pub fn map_entries(home: &[u8]) -> Vec<(String, Entry)> {
    let Ok(mods) = read_modules(home) else { return Vec::new() };
    mods.iter()
        .filter(|(lang, _)| !lang.starts_with('_'))
        .filter_map(|(lang, v)| entry_of(lang, v).ok().map(|e| (lang.clone(), e)))
        .filter(|(_, e)| !e.map_candidates().is_empty())
        .collect()
}

// The language whose "match" holds a file (its path from the repo), with its
// entry, from the tools/modules.json of this Swan; None when no language does.
pub fn language_of(rel: &[u8]) -> Result<Option<(String, Entry)>, Vec<u8>> {
    let mods = read_modules(&swan_home())?;
    for (lang, v) in mods.iter().filter(|(lang, _)| !lang.starts_with('_')) {
        let e = entry_of(lang, v)?;
        if e.holds(rel) {
            return Ok(Some((lang.clone(), e)));
        }
    }
    Ok(None)
}

// One language's entry, from the tools/modules.json of this Swan.
pub fn map_entry(lang: &[u8]) -> Result<Entry, Vec<u8>> {
    let name = String::from_utf8_lossy(lang);
    let mods = read_modules(&swan_home())?;
    let Some(v) = mods.get(&*name) else {
        return Err(format!("no {name} in tools/modules.json").into_bytes());
    };
    entry_of(&name, v)
}

// The placeholders that name Swan's own folders.
fn at_home(s: &str, home: &[u8]) -> Vec<u8> {
    let mut text = s.as_bytes().to_vec();
    put(&mut text, b"{tools}", || [home, b"/.tools"].concat());
    put(&mut text, b"{bin}", || [home, b"/tools/node_modules/.bin"].concat());
    put(&mut text, b"{swan}", || home.to_vec());
    text
}

// The language server a language's map candidates in tools/modules.json
// choose here, ready to start: placeholders filled in, the environment
// children get (as swan map gives its indexers) followed by the entry's own.
pub struct ServerSpec {
    pub cmd: Vec<Vec<u8>>,
    pub env: Vec<Vec<u8>>,
    /// What didOpen says the files are.
    pub language_id: String,
    /// initializationOptions, and the answer to workspace/configuration.
    pub init: Value,
    /// It runs inside eggshell (lsp.rs).
    pub sealed: bool,
    /// How it says it has had its say about a file (live.rs).
    pub settle: Settle,
}

/// How a live server says it is done with a file: the candidate's "settle"
/// and "quiet_ms". live.rs carries each rule and its reason.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Settle {
    /// The file's next published set. quiet: for a server that publishes
    /// nothing for a clean file, the silence that means none.
    Publish { quiet: Option<Duration> },
    /// Asked for (textDocument/diagnostic) once the server is ready.
    Pull,
    /// rust-analyzer: the check a save starts, then the set that follows.
    Check,
}

// One "lsp" or "map_lsp" entry as written. The first whose conditions hold
// is used.
#[derive(Deserialize, Serialize)]
struct Candidate {
    cmd: Vec<String>,
    #[serde(default)]
    env: Vec<String>,
    language_id: Option<String>,
    init: Option<String>,
    #[serde(default)]
    sealed: bool,
    /// It runs the repo's own build files, so it waits for swan trust.
    #[serde(default)]
    runs_repo_code: bool,
    /// One of these exists in the repo.
    #[serde(default)]
    when_file: Vec<String>,
    /// This command exits 0.
    #[serde(default)]
    when_cmd: Vec<String>,
    /// These exist: what the command needs that it does not name itself
    /// (the real server behind the SolidLSP bridge).
    #[serde(default)]
    needs: Vec<String>,
    // Not in the map's fingerprint (map_text): only live answers read them.
    #[serde(default, skip_serializing)]
    settle: Option<String>,
    #[serde(default, skip_serializing)]
    quiet_ms: Option<u64>,
}

// What a server is chosen for, which names it in a refusal.
#[derive(Clone, Copy)]
enum Use {
    Map,
    Live,
}

// What the placeholders stand for (src/modules.goose, ModCtx and expand).
struct Places<'a> {
    walk: &'a Walk,
    repo: Vec<u8>,
    out: Vec<u8>,
    home: Vec<u8>,
    python: Vec<u8>,
    compdb: Vec<u8>,
}

impl Places<'_> {
    fn expand(&self, s: &str) -> Vec<u8> {
        let mut text = at_home(s, &self.home);
        put(&mut text, b"{repo}", || self.repo.clone());
        put(&mut text, b"{out}", || self.out.clone());
        put(&mut text, b"{compdb}", || self.compdb.clone());
        put(&mut text, b"{python}", || self.python.clone());
        put(&mut text, b"{goose_entry_files}", || goose_entry_files(self.walk, &self.repo));
        put(&mut text, b"{java_source_paths}", || java_source_paths(self.walk, &self.repo));
        put(&mut text, b"{rust_std_source}", || {
            let at = rust_std_source(&self.repo);
            let mut src = Vec::new();
            if at.is_empty() {
                src.extend_from_slice(b"null");
            } else {
                json_string(&mut src, &at);
            }
            src
        });
        text
    }
}

// A placeholder in text, replaced by what it stands for; worked out only
// when it is there.
fn put(text: &mut Vec<u8>, from: &[u8], to: impl FnOnce() -> Vec<u8>) {
    if find(text, from) >= 0 {
        let mut next = Vec::new();
        push_replaced(&mut next, text, from, &to());
        *text = next;
    }
}

/// Why no server could be chosen from tools/modules.json, with the words for it.
pub enum Refused {
    NoServer(Vec<u8>),
    Untrusted(Vec<u8>),
    Broken(Vec<u8>),
}

impl Refused {
    pub fn into_why(self) -> Vec<u8> {
        match self {
            Refused::NoServer(w) | Refused::Untrusted(w) | Refused::Broken(w) => w,
        }
    }
}

impl Entry {
    // The server that maps lang here (its "map_lsp" or "lsp" candidates).
    pub fn map_server(&self, walk: &Walk, repo: &[u8], out: &[u8], lang: &[u8]) -> Result<ServerSpec, Vec<u8>> {
        self.server(self.map_candidates(), Use::Map, walk, repo, out, lang).map_err(Refused::into_why)
    }

    // The server that answers live questions about lang here (its "lsp" candidates).
    pub fn live_server(&self, walk: &Walk, repo: &[u8], out: &[u8], lang: &[u8]) -> Result<ServerSpec, Refused> {
        self.server(&self.lsp, Use::Live, walk, repo, out, lang)
    }

    // The first candidate whose conditions hold, where one that runs the
    // repo's code holds only for a trusted repo, ready to start. Err says
    // why there is none.
    fn server(&self, cands: &[Candidate], purpose: Use, walk: &Walk, repo: &[u8], out: &[u8], lang: &[u8]) -> Result<ServerSpec, Refused> {
        let home = swan_home();
        let lang_name = String::from_utf8_lossy(lang);
        if cands.is_empty() {
            return Err(Refused::NoServer(
                match purpose {
                    Use::Map => format!("tools/modules.json names no server to map {lang_name} with"),
                    Use::Live => format!("no live server for {lang_name} in tools/modules.json"),
                }
                .into_bytes(),
            ));
        }
        let trusted = build_trusted(repo);
        let mut l = detect(walk, repo);
        if !trusted {
            l.venv.clear(); // the repo's virtualenv is its own code
        }
        let compdb = if sys::file_exists(&[repo, b"/compile_commands.json"].concat()) {
            repo.to_vec()
        } else if sys::file_exists(&[repo, b"/build/compile_commands.json"].concat()) {
            [repo, b"/build"].concat()
        } else {
            out.to_vec()
        };
        let places = Places { walk, repo: repo.to_vec(), out: out.to_vec(), home: home.clone(), python: python_of(&l), compdb };
        let base = child_env(&l, &[], b"");
        let holds = |c: &Candidate| {
            let file_ok = c.when_file.is_empty() || c.when_file.iter().any(|f| sys::file_exists(&[repo, b"/", f.as_bytes()].concat()));
            let needs_ok = c.needs.iter().all(|p| sys::file_exists(&places.expand(p)));
            file_ok && needs_ok && (c.when_cmd.is_empty() || {
                let argv: Vec<Vec<u8>> = c.when_cmd.iter().map(|s| places.expand(s)).collect();
                let argv: Vec<&[u8]> = argv.iter().map(|a| &a[..]).collect();
                let env: Vec<&[u8]> = base.iter().map(|e| &e[..]).collect();
                let (mut o, mut e) = (Vec::new(), Vec::new());
                sys::run(&argv, repo, &env, 60000, &mut o, &mut e) == 0
            })
        };
        let Some(c) = pick(cands, trusted, holds) else {
            return Err(if !trusted && cands.iter().any(|c| c.runs_repo_code) {
                Refused::Untrusted(untrusted_note(format!(" the {lang_name} language server").as_bytes(), repo))
            } else {
                Refused::NoServer(
                    match purpose {
                        Use::Map => format!("no server to map {lang_name} with applies here"),
                        Use::Live => format!("no live server for {lang_name} applies here"),
                    }
                    .into_bytes(),
                )
            });
        };
        if c.cmd.is_empty() {
            return Err(Refused::Broken(format!("tools/modules.json, {lang_name}: a server with no cmd").into_bytes()));
        }
        let init_text = c.init.as_deref().map_or_else(|| b"{}".to_vec(), |s| places.expand(s));
        let init = serde_json::from_slice(&init_text).map_err(|e| Refused::Broken(format!("tools/modules.json, {lang_name}: its init is not JSON once filled in: {e}").into_bytes()))?;
        let settle = match c.settle.as_deref() {
            None | Some("publish") => Settle::Publish { quiet: c.quiet_ms.filter(|&ms| ms > 0).map(Duration::from_millis) },
            Some("pull") => Settle::Pull,
            Some("check") => Settle::Check,
            // The map never waits for a settle: a word it does not know is a live refusal only.
            Some(_) if matches!(purpose, Use::Map) => Settle::Publish { quiet: None },
            Some(other) => return Err(Refused::Broken(format!("tools/modules.json, {lang_name}: settle \"{other}\" is not publish, pull or check").into_bytes())),
        };
        let mut env = base;
        env.extend(c.env.iter().map(|s| places.expand(s)));
        Ok(ServerSpec {
            cmd: c.cmd.iter().map(|s| places.expand(s)).collect(),
            env,
            language_id: c.language_id.clone().unwrap_or_else(|| lang_name.to_string()),
            init,
            sealed: c.sealed,
            settle,
        })
    }
}

fn pick(cands: &[Candidate], trusted: bool, holds: impl Fn(&Candidate) -> bool) -> Option<&Candidate> {
    cands.iter().find(|c| (trusted || !c.runs_repo_code) && holds(c))
}

// The repo's Goose programs as a JSON array of absolute paths: the .goose
// files that define fn main( at the start of a line. Goose's server checks
// each open file as a program of its own unless told which programs there
// are. At most 32.
fn goose_entry_files(walk: &Walk, repo: &[u8]) -> Vec<u8> {
    let mut out = vec![b'['];
    let mut count = 0;
    walk.each_file(repo, |full, name| {
        let mut text = Vec::new();
        if count < 32 && ends_with(name, b".goose") && sys::read_file(full, &mut text) && (text.starts_with(b"fn main(") || find(&text, b"\nfn main(") >= 0) {
            if count > 0 {
                out.push(b',');
            }
            json_string(&mut out, full);
            count += 1;
        }
    });
    out.push(b']');
    out
}

// The repo's Java source folders as a JSON array of repo-relative paths, for
// a language server that opens the repo as plain folders (no build import):
// each .java file's folder with its package's own folders taken off the end
// (src/main/java/shapes/Shape.java in package shapes gives src/main/java).
// A file whose path does not end in its package is left out; one with no
// package line gives its own folder. At most 64 folders.
fn java_source_paths(walk: &Walk, repo: &[u8]) -> Vec<u8> {
    let mut roots: Vec<Vec<u8>> = Vec::new();
    walk.each_file(repo, |full, name| {
        if roots.len() >= 64 || !ends_with(name, b".java") || full.len() <= repo.len() + 1 {
            return;
        }
        let mut text = Vec::new();
        if !sys::read_file(full, &mut text) {
            return;
        }
        let rel = &full[repo.len() + 1..];
        let dir = match rel.iter().rposition(|&b| b == b'/') {
            Some(slash) => &rel[..slash],
            None => b".",
        };
        let head = &text[..text.len().min(8192)];
        let mut pkg: Vec<u8> = Vec::new();
        for line in head.split(|&b| b == b'\n') {
            let t = trim_ascii(line);
            if pkg.is_empty() && t.starts_with(b"package ") {
                if let Some(semi) = t.iter().position(|&b| b == b';') {
                    if semi > 8 {
                        for &ch in trim_ascii(&t[8..semi]) {
                            pkg.push(if ch == b'.' { b'/' } else { ch });
                        }
                    }
                }
            }
        }
        let root: Vec<u8> = if pkg.is_empty() {
            dir.to_vec()
        } else if dir == pkg.as_slice() {
            b".".to_vec()
        } else if dir.len() > pkg.len() && dir[dir.len() - pkg.len() - 1] == b'/' && dir.ends_with(&pkg) {
            dir[..dir.len() - pkg.len() - 1].to_vec()
        } else {
            Vec::new()
        };
        if !root.is_empty() && !roots.contains(&root) {
            roots.push(root);
        }
    });
    let mut out = vec![b'['];
    for (i, r) in roots.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        json_string(&mut out, r);
    }
    out.push(b']');
    out
}

fn trim_ascii(mut b: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = b.split_first() {
        if first.is_ascii_whitespace() { b = rest; } else { break; }
    }
    while let Some((&last, rest)) = b.split_last() {
        if last.is_ascii_whitespace() { b = rest; } else { break; }
    }
    b
}

/// Placeholders expanded in `tools/modules.json` commands and environments.
pub(crate) struct ModCtx {
    pub repo: Vec<u8>,
    pub out: Vec<u8>,
    pub home: Vec<u8>,
    pub python: Vec<u8>,
    pub compdb: Vec<u8>,
    pub trusted: bool,
}

pub(crate) fn mod_ctx(repo: &[u8], out: &[u8], home: &[u8], l: &Langs) -> ModCtx {
    let compdb = if sys::file_exists(&[repo, b"/compile_commands.json"].concat()) {
        repo.to_vec()
    } else if sys::file_exists(&[repo, b"/build/compile_commands.json"].concat()) {
        [repo, b"/build"].concat()
    } else {
        out.to_vec()
    };
    ModCtx {
        repo: repo.to_vec(),
        out: out.to_vec(),
        home: home.to_vec(),
        python: python_of(l),
        compdb,
        trusted: build_trusted(repo),
    }
}

fn expand_ctx(s: &str, c: &ModCtx) -> Vec<u8> {
    let mut text = at_home(s, &c.home);
    put(&mut text, b"{repo}", || c.repo.clone());
    put(&mut text, b"{out}", || c.out.clone());
    put(&mut text, b"{compdb}", || c.compdb.clone());
    put(&mut text, b"{python}", || c.python.clone());
    text
}

fn build_cmd(
    cand: &Value,
    c: &ModCtx,
    items: &[u8],
    argv: &mut Vec<Vec<u8>>,
    env_out: &mut Vec<Vec<u8>>,
) -> bool {
    let Some(cmd) = cand.get("cmd").and_then(Value::as_array) else {
        return false;
    };
    let mut ok = true;
    for part in cmd {
        let Some(s) = part.as_str() else { continue };
        if s == "{files}" || s == "{tests}" {
            let mut any = false;
            for it in items.split(|&b| b == b'\n') {
                if !it.is_empty() {
                    argv.push(it.to_vec());
                    any = true;
                }
            }
            if !any {
                ok = false;
            }
        } else {
            argv.push(expand_ctx(s, c));
        }
    }
    if let Some(env_list) = cand.get("env").and_then(Value::as_array) {
        for kv in env_list {
            if let Some(s) = kv.as_str() {
                env_out.push(expand_ctx(s, c));
            }
        }
    }
    ok
}

fn cand_applies(cand: &Value, c: &ModCtx, env_base: &[Vec<u8>]) -> bool {
    let runs_repo = cand
        .get("runs_repo_code")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut ok = !runs_repo || c.trusted;
    if let Some(files) = cand.get("when_file").and_then(Value::as_array) {
        let found = files.iter().any(|f| {
            f.as_str()
                .is_some_and(|s| sys::file_exists(&[&c.repo[..], b"/", s.as_bytes()].concat()))
        });
        if !found {
            ok = false;
        }
    }
    if ok {
        if let Some(probe) = cand.get("when_cmd").and_then(Value::as_array) {
            let argv_owned: Vec<Vec<u8>> = probe
                .iter()
                .filter_map(Value::as_str)
                .map(|s| expand_ctx(s, c))
                .collect();
            let argv: Vec<&[u8]> = argv_owned.iter().map(|a| a.as_slice()).collect();
            let env: Vec<&[u8]> = env_base.iter().map(|e| e.as_slice()).collect();
            let (mut o, mut e) = (Vec::new(), Vec::new());
            if sys::run(&argv, &c.repo, &env, 60000, &mut o, &mut e) != 0 {
                ok = false;
            }
        }
    }
    ok
}

/// Runs the first applicable candidate of `kind` for `lang` from `tools/modules.json`.
/// Returns its exit code, or -100 when no candidate applies.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_module(
    home: &[u8],
    lang: &str,
    kind: &str,
    c: &ModCtx,
    env_base: &[Vec<u8>],
    items: &[u8],
    output: &mut Vec<u8>,
    source: &mut Vec<u8>,
    parser: &mut Vec<u8>,
) -> i32 {
    let mods = match read_modules(home) {
        Ok(m) => m,
        Err(e) => {
            output.extend_from_slice(&e);
            return -100;
        }
    };
    let Some(list) = mods
        .get(lang)
        .and_then(|v| v.get(kind))
        .and_then(Value::as_array)
    else {
        return -100;
    };
    let mut code = -100;
    for cand in list {
        if !cand_applies(cand, c, env_base) {
            continue;
        }
        let mut argv_owned = Vec::new();
        let mut extra = Vec::new();
        if !build_cmd(cand, c, items, &mut argv_owned, &mut extra) {
            continue;
        }
        if let Some(src) = cand.get("source").and_then(Value::as_str) {
            source.extend_from_slice(src.as_bytes());
        }
        if let Some(ps) = cand.get("parser").and_then(Value::as_str) {
            parser.extend_from_slice(ps.as_bytes());
        }
        let mut env_owned: Vec<Vec<u8>> = env_base.to_vec();
        env_owned.extend(extra);
        let argv: Vec<&[u8]> = argv_owned.iter().map(|a| a.as_slice()).collect();
        let env: Vec<&[u8]> = env_owned.iter().map(|e| e.as_slice()).collect();
        let mut err = Vec::new();
        let t0 = std::time::Instant::now();
        code = sys::run(&argv, &c.repo, &env, 3600000, output, &mut err);
        output.extend_from_slice(&err);
        let ms = (t0.elapsed().as_secs_f64() * 1000.0) as i64;
        let src_note = if source.is_empty() {
            String::new()
        } else {
            format!(" ({})", String::from_utf8_lossy(source))
        };
        sys::write_stderr(
            format!("{lang} {kind}{src_note}: exit {code} after {ms} ms\n").as_bytes(),
        );
        break;
    }
    code
}

/// GitHub Actions annotations, which ruff and biome both write:
/// `::error title=…,file=…,line=…,col=…,endLine=…,endColumn=…::message`
pub(crate) fn parse_github(
    text: &[u8],
    repo: &[u8],
    source: &[u8],
    rows: &mut Vec<u8>,
) -> i64 {
    let mut n = 0;
    for line in text.split(|&c| c == b'\n') {
        if !line.starts_with(b"::") {
            continue;
        }
        let sp = find(line, b" ");
        let end_rel = find(&line[2..], b"::");
        if sp <= 2 || end_rel <= sp {
            continue;
        }
        let end = end_rel as usize + 2;
        let sev = &line[2..sp as usize];
        let props = &line[sp as usize + 1..end];
        let msg = &line[end + 2..];
        let mut file: &[u8] = b"";
        let mut ln: i64 = 1;
        let mut cn: i64 = 1;
        let mut title: &[u8] = b"";
        for kv in props.split(|&c| c == b',') {
            let eq = find(kv, b"=");
            if eq > 0 {
                let k = &kv[..eq as usize];
                let v = &kv[eq as usize + 1..];
                if k == b"file" {
                    file = v;
                } else if k == b"line" {
                    if let Some(x) = parse_int(v) {
                        ln = x;
                    }
                } else if k == b"col" {
                    if let Some(x) = parse_int(v) {
                        cn = x;
                    }
                } else if k == b"title" {
                    title = v;
                }
            }
        }
        if file.is_empty() {
            continue;
        }
        let sev_out: &[u8] = if sev == b"error" {
            b"error"
        } else if sev == b"warning" {
            b"warning"
        } else {
            b"info"
        };
        put_row(
            rows,
            relative_to(repo, file),
            ln - 1,
            cn - 1,
            ln - 1,
            cn - 1,
            sev_out,
            source,
            title,
            msg,
        );
        n += 1;
    }
    n
}

pub(crate) fn module_langs(l: &Langs) -> Vec<&'static str> {
    let mut out = Vec::new();
    if l.py {
        out.push("python");
    }
    if l.ts || l.js {
        out.push("typescript");
    }
    if l.cargo {
        out.push("rust");
    }
    out
}

pub(crate) fn lang_of_path(p: &[u8]) -> &'static str {
    if ends_with(p, b".py") || ends_with(p, b".pyi") {
        return "python";
    }
    if ends_with(p, b".rs") {
        return "rust";
    }
    if ends_with(p, b".kt") || ends_with(p, b".kts") {
        return "kotlin";
    }
    if ends_with(p, b".java") {
        return "java";
    }
    if ends_with(p, b".goose") {
        return "goose";
    }
    if ends_with(p, b".go") {
        return "go";
    }
    if ends_with(p, b".c")
        || ends_with(p, b".cc")
        || ends_with(p, b".cpp")
        || ends_with(p, b".cxx")
        || ends_with(p, b".h")
        || ends_with(p, b".hpp")
        || ends_with(p, b".hh")
        || ends_with(p, b".hxx")
        || ends_with(p, b".cu")
        || ends_with(p, b".cuh")
    {
        return "cpp";
    }
    if ends_with(p, b".cs") {
        return "csharp";
    }
    if ends_with(p, b".lua") {
        return "lua";
    }
    if ends_with(p, b".glsl")
        || ends_with(p, b".vert")
        || ends_with(p, b".frag")
        || ends_with(p, b".comp")
        || ends_with(p, b".geom")
        || ends_with(p, b".tesc")
        || ends_with(p, b".tese")
    {
        return "glsl";
    }
    if ends_with(p, b".hlsl") || ends_with(p, b".hlsli") || ends_with(p, b".fx") {
        return "hlsl";
    }
    if ends_with(p, b".wgsl") {
        return "wgsl";
    }
    if ends_with(p, b".ts")
        || ends_with(p, b".tsx")
        || ends_with(p, b".mts")
        || ends_with(p, b".cts")
        || ends_with(p, b".js")
        || ends_with(p, b".jsx")
        || ends_with(p, b".mjs")
        || ends_with(p, b".cjs")
    {
        return "typescript";
    }
    ""
}

fn abs_path(p: &[u8]) -> Vec<u8> {
    match sys::realpath(p) {
        Some(o) => o,
        None => die(&[&b"swan: no such path: "[..], p].concat()),
    }
}

pub fn format_main(repo_arg: &[u8], out_arg: &[u8], files: &[u8], report: &mut Vec<u8>) -> bool {
    let repo = abs_path(repo_arg);
    let out = abs_path(out_arg);
    let home = swan_home();
    let mut walk = Walk::default();
    walk.load(&repo, &out);
    let mut l = detect(&walk, &repo);
    if !build_trusted(&repo) {
        l.venv.clear(); // the repo's virtualenv is its own code
    }
    let c = mod_ctx(&repo, &out, &home, &l);
    let base_env = child_env(&l, &[], b"");
    let mut ok = true;
    for lang in ["python", "typescript", "rust"] {
        let mut mine = Vec::new();
        for f in files.split(|&b| b == b'\n') {
            if !f.is_empty() && lang_of_path(f) == lang {
                mine.extend_from_slice(f);
                mine.push(b'\n');
            }
        }
        if !mine.is_empty() {
            let (mut o, mut src, mut par) = (Vec::new(), Vec::new(), Vec::new());
            let code = run_module(&home, lang, "format", &c, &base_env, &mine, &mut o, &mut src, &mut par);
            if code == -100 {
                report.extend_from_slice(
                    format!("{lang}: no formatter in tools/modules.json applies\n").as_bytes(),
                );
            } else {
                report.extend_from_slice(format!("{lang} format: exit {code}\n").as_bytes());
                if code != 0 {
                    ok = false;
                    let tail = if o.len() > 600 { &o[o.len() - 600..] } else { &o[..] };
                    report.extend_from_slice(tail);
                    report.push(b'\n');
                }
            }
        }
    }
    report.extend_from_slice(b"positions in reformatted files are stale until update_map");
    ok
}

pub(crate) fn affected_tests(db: &Db, ids: &[u8], depth: i64) -> Vec<u8> {
    let mut sql = Vec::new();
    push_replaced(
        &mut sql,
        b"WITH RECURSIVE up(id, depth) AS (
            SELECT id, 0 FROM symbols WHERE id IN (#IDS#)
            UNION
            -- an override is reached through calls to what it overrides
            SELECT related_id, 0 FROM relationships WHERE symbol_id IN (#IDS#) AND is_impl = 1
            UNION
            SELECT o.enclosing_id, up.depth + 1 FROM up
            JOIN occurrences o ON o.symbol_id = up.id AND o.is_def = 0 AND o.is_import = 0
            WHERE up.depth < ?1 AND o.enclosing_id IS NOT NULL)
        SELECT DISTINCT s.def_file, s.scip LIKE 'rust-analyzer %/tests/%' FROM up JOIN symbols s ON s.id = up.id
        WHERE s.def_file IS NOT NULL",
        b"#IDS#",
        ids,
    );
    let st = db.prepare_or_die(&sql);
    st.bind_int(1, depth);
    let mut tests = Vec::new();
    while st.step_checked() {
        let f = st.col_text(0);
        // Rust keeps unit tests in a `mod tests` inside the source file.
        if is_test_path(&f) || st.col_int(1) == 1 {
            tests.extend_from_slice(&f);
            tests.push(b'\n');
        }
    }
    tests
}

pub fn test_main(
    repo_arg: &[u8],
    out_arg: &[u8],
    target: &[u8],
    rel: &[u8],
    depth: i64,
    report: &mut Vec<u8>,
) -> bool {
    let repo = abs_path(repo_arg);
    let out = abs_path(out_arg);
    let home = swan_home();
    let db_path = [&out[..], b"/swan.db"].concat();
    let db = match Db::open_existing(&db_path) {
        Ok(d) => d,
        Err(e) => die(&[&b"swan: cannot open "[..], &db_path, b": ", &e].concat()),
    };
    let fr = Fresh::load(&db);
    let mut ids = Vec::new();
    let mut tests = Vec::new();
    if sys::file_exists(&[&repo[..], b"/", target].concat()) {
        if is_test_path(target) {
            tests.extend_from_slice(target);
            tests.push(b'\n');
        }
        let st = db.prepare_or_die(
            b"SELECT id FROM symbols WHERE def_file = ?1 AND in_repo = 1 AND kind NOT IN ('parameter', 'module')",
        );
        st.bind_text(1, target);
        while st.step_checked() {
            if !ids.is_empty() {
                ids.push(b',');
            }
            push_int(&mut ids, st.col_int(0));
        }
    } else {
        let mut ignored = Vec::new();
        let (t_ids, matched) = targets(&db, &fr, target, rel, &mut ignored);
        if matched > 1 {
            report.push(b'\'');
            report.extend_from_slice(target);
            report.extend_from_slice(format!("' matches {matched} symbols; pass relative_path").as_bytes());
            drop(fr);
            drop(db);
            return false;
        }
        ids = t_ids;
    }
    if !ids.is_empty() {
        tests.extend_from_slice(&affected_tests(&db, &ids, depth));
    }
    drop(fr);
    drop(db);

    let mut uniq = Vec::new();
    for t in tests.split(|&b| b == b'\n') {
        if !t.is_empty() {
            let line = [t, b"\n"].concat();
            if find(&uniq, &line) < 0 {
                uniq.extend_from_slice(&line);
            }
        }
    }
    if uniq.is_empty() {
        report.extend_from_slice(b"no test reaches ");
        report.extend_from_slice(target);
        report.extend_from_slice(format!(" (looked {depth} calls out)").as_bytes());
        return true;
    }
    report.extend_from_slice(b"tests that reach ");
    report.extend_from_slice(target);
    report.extend_from_slice(b":\n");
    report.extend_from_slice(&uniq);

    let mut walk = Walk::default();
    walk.load(&repo, &out);
    let mut l = detect(&walk, &repo);
    if !build_trusted(&repo) {
        l.venv.clear(); // the repo's virtualenv is its own code
    }
    let c = mod_ctx(&repo, &out, &home, &l);
    let base_env = child_env(&l, &[], b"");
    let mut all_ok = true;
    for lang in ["python", "typescript", "rust"] {
        let mut mine = Vec::new();
        for f in uniq.split(|&b| b == b'\n') {
            if !f.is_empty() && lang_of_path(f) == lang {
                mine.extend_from_slice(f);
                mine.push(b'\n');
            }
        }
        if !mine.is_empty() {
            let (mut o, mut src, mut par) = (Vec::new(), Vec::new(), Vec::new());
            let code = run_module(&home, lang, "test", &c, &base_env, &mine, &mut o, &mut src, &mut par);
            if code == -100 {
                report.extend_from_slice(
                    format!("{lang}: no test runner in tools/modules.json applies\n").as_bytes(),
                );
                continue;
            }
            let status = if code == 0 { "passed" } else { "FAILED" };
            report.extend_from_slice(format!("{lang} tests: {status} (exit {code})\n").as_bytes());
            if code != 0 {
                all_ok = false;
            }
            let tail = if o.len() > 1500 { &o[o.len() - 1500..] } else { &o[..] };
            report.extend_from_slice(tail);
            report.push(b'\n');
        }
    }
    all_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go_candidates() -> Vec<Candidate> {
        let text = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/modules.json")).unwrap();
        let mods: Value = serde_json::from_slice(&text).unwrap();
        serde_json::from_value(mods["go"]["lsp"].clone()).unwrap()
    }

    // Go's server through SolidLSP runs sealed either way; for a repo not
    // trusted it is the entry that keeps the Go toolchain off the network
    // (GOPROXY=off), never the one marked as running the repo's code.
    #[test]
    fn an_untrusted_repo_never_gets_a_server_that_runs_its_code() {
        let cands = go_candidates();
        let untrusted = pick(&cands, false, |_| true).unwrap();
        assert!(!untrusted.runs_repo_code && untrusted.sealed);
        assert!(untrusted.env.iter().any(|e| e == "GOPROXY=off"));
        let trusted = pick(&cands, true, |_| true).unwrap();
        assert!(trusted.runs_repo_code && trusted.sealed);
        assert!(!trusted.env.iter().any(|e| e == "GOPROXY=off"));
        let only_code: Vec<Candidate> = cands.into_iter().filter(|c| c.runs_repo_code).collect();
        assert!(pick(&only_code, false, |_| true).is_none());
    }

    // The languages mapped through a server, each with its own files: Lua and
    // PHP by their "map_lsp" servers (SolidLSP, sealed, never the repo's
    // code), Go and Goose by "map": "lsp".
    #[test]
    fn map_entries_name_their_files_and_run_sealed() {
        let home = concat!(env!("CARGO_MANIFEST_DIR"), "/..").as_bytes();
        let entries = map_entries(home);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["go", "goose", "lua", "php"]);
        let of = |n: &str| &entries.iter().find(|(l, _)| l == n).unwrap().1;
        assert!(of("lua").holds(b"init.lua") && !of("go").holds(b"main.goose") && of("goose").holds(b"main.goose"));
        assert!(of("php").holds(b"index.php") && of("php").holds(b"page.phtml") && !of("php").holds(b"php.ini"));
        for lang in ["lua", "php"] {
            let c = pick(of(lang).map_candidates(), false, |_| true).unwrap();
            assert!(c.sealed && !c.runs_repo_code && !c.needs.is_empty(), "{lang}");
            assert!(c.cmd[1].ends_with("/tools/solidlsp/bridge.py"), "{lang}");
        }
    }
}
