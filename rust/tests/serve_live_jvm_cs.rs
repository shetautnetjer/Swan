// End-to-end checks for Java/Kotlin/C# live LSP support in Rust:
// - {java_source_paths} expansion from .java package declarations
// - Mock IntelliJ server: waits for $/progress end AND intellij/workspaceImportState FINISHED,
//   and surfaces import_failed refusal when intellij/importLog reports failed: true
// - Live diagnostics on copies of fixtures/tiny-java, fixtures/tiny-kt, fixtures/tiny-cs

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .unwrap()
}

fn python() -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .map(|d| format!("{d}/python3"))
        .find(|p| Path::new(p).exists())
        .expect("python3 on PATH")
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("swan-live-jvm-cs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_map(map_dir: &Path, repo: &Path) {
    fs::create_dir_all(map_dir).unwrap();
    let status = Command::new(python())
        .args([
            "-I",
            "-c",
            "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.execute('CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)'); c.execute('INSERT INTO meta VALUES (?, ?)', ('root', sys.argv[2])); c.commit()",
        ])
        .arg(map_dir.join("swan.db"))
        .arg(repo)
        .status()
        .unwrap();
    assert!(status.success());
}

fn run_swan(home: &Path, args: &[&str], trusted: bool, budget_ms: u64) -> (i32, Value) {
    let mut cmd = Command::new(home.join("bin/swan"));
    cmd.args(args)
        .env_remove("SWAN_TRUST_BUILD")
        .env_remove("SWAN_SANDBOX")
        .env_remove("SWAN_GOOSE_SERVE")
        .env("SWAN_LIVE_BUDGET_MS", budget_ms.to_string());
    if trusted {
        cmd.env("SWAN_TRUST_BUILD", "1");
    }
    let out = cmd.output().unwrap();
    let json = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
        panic!(
            "not JSON (exit {:?}):\nstdout: {}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap_or(-1), json)
}

fn not_fetched(lang: &str) -> Option<String> {
    let r = repo_root();
    let mods: Value = serde_json::from_slice(&fs::read(r.join("tools/modules.json")).unwrap()).unwrap();
    let c = &mods[lang]["lsp"][0];
    let home = r.to_str().unwrap();
    let needs = c["needs"].as_array().cloned().unwrap_or_default();
    let paths = c["cmd"].as_array().unwrap().iter().take(1).chain(&needs);
    paths
        .map(|p| {
            p.as_str()
                .unwrap()
                .replace("{tools}", &format!("{home}/.tools"))
                .replace("{bin}", &format!("{home}/tools/node_modules/.bin"))
                .replace("{swan}", home)
        })
        .find(|p| !Path::new(p).exists())
}

// A minimal mock LSP server for testing {java_source_paths} and IntelliJ import notifications.
const MOCK_LSP: &str = r#"
import json, os, sys, threading

mode = sys.argv[1]
out_file = sys.argv[2] if len(sys.argv) > 2 else None
out = sys.stdout.buffer
lock = threading.Lock()
docs = {}
ij_ready = False

def send(obj):
    body = json.dumps(obj).encode()
    with lock:
        out.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        out.flush()

def notify(method, params):
    send({"jsonrpc": "2.0", "method": method, "params": params})

def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.decode().strip()
        if not line:
            break
        k, v = line.split(":", 1)
        headers[k.strip().lower()] = v.strip()
    n = int(headers["content-length"])
    return json.loads(sys.stdin.buffer.read(n))

while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method", "")
    mid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        if out_file:
            with open(out_file, "w") as f:
                json.dump(params.get("initializationOptions"), f)
        send({"jsonrpc": "2.0", "id": mid, "result": {"capabilities": {
            "textDocumentSync": 1,
            "diagnosticProvider": {"interFileDependencies": True, "workspaceDiagnostics": False}
        }}})
    elif method == "initialized":
        if mode == "ij_wait":
            notify("intellij/workspaceImportStatus", {"blockedFolders": []})
            def start_imp():
                notify("$/progress", {"token": "k3f9importing", "value": {"kind": "begin", "title": "Importing"}})
                notify("intellij/importLog", {"type": 3, "message": "Importing with Gradle", "started": True, "succeeded": False, "failed": False})
            def log_ok():
                # Intentionally before progress ends and before FINISHED!
                notify("intellij/importLog", {"type": 3, "message": "Workspace imported successfully", "started": False, "succeeded": True, "failed": False})
            def finish_imp():
                global ij_ready
                ij_ready = True
                notify("$/progress", {"token": "k3f9importing", "value": {"kind": "end"}})
                notify("intellij/workspaceImportState", {"phase": "FINISHED", "folders": []})
            threading.Timer(0.45, start_imp).start()
            threading.Timer(0.65, log_ok).start()
            threading.Timer(1.2, finish_imp).start()
        elif mode == "ij_fail":
            notify("intellij/workspaceImportStatus", {"blockedFolders": []})
            def start_imp():
                notify("$/progress", {"token": "k3f9importing", "value": {"kind": "begin", "title": "Importing"}})
                notify("intellij/importLog", {"type": 3, "message": "Importing with Gradle", "started": True, "succeeded": False, "failed": False})
            def fail_imp():
                notify("$/progress", {"token": "k3f9importing", "value": {"kind": "end"}})
                notify("intellij/importLog", {"type": 3, "message": "Gradle sync failed: missing SDK", "started": False, "succeeded": False, "failed": True})
                notify("intellij/workspaceImportState", {"phase": "FINISHED", "folders": []})
            threading.Timer(0.2, start_imp).start()
            threading.Timer(0.5, fail_imp).start()
    elif method == "textDocument/didOpen":
        doc = params["textDocument"]
        docs[doc["uri"]] = doc["text"]
        if mode == "java_init":
            notify("textDocument/publishDiagnostics", {"uri": doc["uri"], "version": doc["version"], "diagnostics": []})
    elif method == "textDocument/didChange":
        docs[params["textDocument"]["uri"]] = params["contentChanges"][0]["text"]
    elif method == "textDocument/diagnostic":
        uri = params["textDocument"]["uri"]
        items = []
        if ij_ready and "broken" in docs.get(uri, ""):
            items = [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 6}}, "severity": 1, "code": "ERR", "message": "broken code"}]
        send({"jsonrpc": "2.0", "id": mid, "result": {"kind": "full", "items": items}})
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": mid, "result": None})
    elif method == "exit":
        break
"#;

#[test]
fn java_source_paths_expands_package_roots_to_json_array() {
    let s = Scratch::new("java-paths");
    let (home, repo, map) = (s.0.join("home"), s.0.join("repo"), s.0.join("map"));
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("tools")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_swan"), home.join("bin/swan")).unwrap();

    let mock_py = s.0.join("mock_lsp.py");
    fs::write(&mock_py, MOCK_LSP).unwrap();
    let init_out = s.0.join("init_opts.json");

    let mods = json!({
        "java": {
            "match": [".java"],
            "lsp": [{
                "cmd": [python(), "-I", &mock_py, "java_init", &init_out],
                "language_id": "java",
                "settle": "publish",
                "init": "{\"paths\":{java_source_paths}}"
            }]
        }
    });
    fs::write(home.join("tools/modules.json"), mods.to_string()).unwrap();

    // Main source root, test source root, root-level file without package, and mismatched package (excluded).
    fs::create_dir_all(repo.join("src/main/java/shapes")).unwrap();
    fs::write(repo.join("src/main/java/shapes/Shape.java"), "package shapes;\npublic interface Shape {}\n").unwrap();
    fs::create_dir_all(repo.join("src/test/java/shapes")).unwrap();
    fs::write(repo.join("src/test/java/shapes/ShapeTest.java"), "package shapes;\nclass ShapeTest {}\n").unwrap();
    fs::create_dir_all(repo.join("plain")).unwrap();
    fs::write(repo.join("plain/NoPkg.java"), "class NoPkg {}\n").unwrap();
    fs::create_dir_all(repo.join("wrong/dir")).unwrap();
    fs::write(repo.join("wrong/dir/Bad.java"), "package other.pkg;\nclass Bad {}\n").unwrap();

    make_map(&map, &repo);
    let (code, res) = run_swan(&home, &["broke", map.to_str().unwrap(), "src/main/java/shapes/Shape.java"], false, 15000);
    assert_eq!(code, 0, "broke failed: {res}");

    let init: Value = serde_json::from_str(&fs::read_to_string(&init_out).unwrap()).unwrap();
    let mut paths: Vec<String> = init["paths"]
        .as_array()
        .expect("paths must be a JSON array")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    paths.sort();
    assert_eq!(paths, vec!["plain", "src/main/java", "src/test/java"]);
}

#[test]
fn mock_intellij_waits_for_progress_and_workspace_import_state() {
    let s = Scratch::new("ij-wait");
    let (home, repo, map) = (s.0.join("home"), s.0.join("repo"), s.0.join("map"));
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("tools")).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_swan"), home.join("bin/swan")).unwrap();

    let mock_py = s.0.join("mock_lsp.py");
    fs::write(&mock_py, MOCK_LSP).unwrap();
    let mods = json!({
        "kotlin": {
            "match": [".kt"],
            "lsp": [{
                "cmd": [python(), "-I", &mock_py, "ij_wait"],
                "language_id": "kotlin",
                "settle": "pull",
                "init": "{}"
            }]
        }
    });
    fs::write(home.join("tools/modules.json"), mods.to_string()).unwrap();
    fs::write(repo.join("Main.kt"), "broken\n").unwrap();

    make_map(&map, &repo);
    let (code, res) = run_swan(&home, &["broke", map.to_str().unwrap(), "Main.kt"], false, 15000);
    assert_eq!(code, 1, "expected error once import finished, got: {res}");
    assert_eq!(res["files"][0]["asked"], json!(true), "{res}");
    assert!(!res["files"][0]["new_errors"].as_array().unwrap().is_empty(), "{res}");
}

#[test]
fn mock_intellij_surfaces_import_failed_refusal() {
    let s = Scratch::new("ij-fail");
    let (home, repo, map) = (s.0.join("home"), s.0.join("repo"), s.0.join("map"));
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("tools")).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_swan"), home.join("bin/swan")).unwrap();

    let mock_py = s.0.join("mock_lsp.py");
    fs::write(&mock_py, MOCK_LSP).unwrap();
    let mods = json!({
        "kotlin": {
            "match": [".kt"],
            "lsp": [{
                "cmd": [python(), "-I", &mock_py, "ij_fail"],
                "language_id": "kotlin",
                "settle": "pull",
                "init": "{}"
            }]
        }
    });
    fs::write(home.join("tools/modules.json"), mods.to_string()).unwrap();
    fs::write(repo.join("Main.kt"), "fun main() {}\n").unwrap();

    make_map(&map, &repo);
    let (code, res) = run_swan(&home, &["broke", map.to_str().unwrap(), "Main.kt"], false, 15000);
    assert_ne!(code, 0, "expected failure on import_failed, got: {res}");
    let text = res.to_string();
    assert!(text.contains("import_failed") && text.contains("Gradle sync failed: missing SDK"), "{res}");
}

fn check_real_fixture(lang: &str, fixture: &str, rel: &str, plant_find: &str, plant_replace: &str) {
    if let Some(missing) = not_fetched(lang) {
        eprintln!("{lang}: live server not fetched ({missing} missing); skipping.");
        return;
    }
    let r = repo_root();
    let s = Scratch::new(lang);
    let (home, copy, map) = (s.0.join("home"), s.0.join("repo"), s.0.join("map"));
    fs::create_dir_all(home.join("bin")).unwrap();
    std::os::unix::fs::symlink(r.join("tools"), home.join("tools")).unwrap();
    std::os::unix::fs::symlink(r.join(".tools"), home.join(".tools")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_swan"), home.join("bin/swan")).unwrap();
    if r.join("bin/eggshell").exists() {
        fs::copy(r.join("bin/eggshell"), home.join("bin/eggshell")).unwrap();
    }
    let status = Command::new("cp").arg("-r").arg(r.join("fixtures").join(fixture)).arg(&copy).status().unwrap();
    assert!(status.success());
    make_map(&map, &copy);

    let (code, clean) = run_swan(&home, &["broke", map.to_str().unwrap(), rel], true, 120000);
    assert_eq!(code, 0, "{lang} clean failed: {clean}");
    assert_eq!(clean["files"][0]["asked"], json!(true), "{lang}: {clean}");
    assert_eq!(clean["files"][0]["new_errors"], json!([]), "{lang}: {clean}");

    let file = copy.join(rel);
    let orig = fs::read_to_string(&file).unwrap();
    fs::write(&file, orig.replacen(plant_find, plant_replace, 1)).unwrap();
    let (code, broken) = run_swan(&home, &["broke", map.to_str().unwrap(), rel], true, 120000);
    assert_eq!(code, 1, "{lang} broken did not report error: {broken}");
    assert!(!broken["files"][0]["new_errors"].as_array().unwrap().is_empty(), "{lang}: {broken}");
}

#[test]
fn live_diagnostics_tiny_java_kt_cs() {
    check_real_fixture("java", "tiny-java", "src/main/java/shapes/Shapes.java", "return total;", "return \"oops\";");
    check_real_fixture("kotlin", "tiny-kt", "src/main/kotlin/demo/Main.kt", "println(totalArea(shapes))", "val x: Int = \"text\"\n    println(totalArea(shapes))");
    check_real_fixture("csharp", "tiny-cs", "src/Program.cs", "var left = Combat.Strike(hero, 10);", "int left = \"oops\";");
}
