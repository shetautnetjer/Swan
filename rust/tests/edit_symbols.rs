// End-to-end checks for native Rust symbol editing and rename_symbol without Goose.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("rust/ sits under repository root")
        .canonicalize()
        .expect("canonical repository root")
}

fn python() -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .map(|d| format!("{d}/python3"))
        .find(|p| Path::new(p).exists())
        .expect("python3 on PATH")
}

fn sqlite_exec(db: &Path, sql: &str, params: &[&str]) {
    let mut cmd = Command::new(python());
    cmd.args([
        "-I",
        "-c",
        "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.execute(sys.argv[2], sys.argv[3:]); c.commit(); c.close()",
    ])
    .arg(db)
    .arg(sql);
    for p in params {
        cmd.arg(p);
    }
    let status = cmd.status().expect("run python3 sqlite3");
    assert!(status.success(), "sqlite update failed for {sql}");
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&from, &to);
        } else if ty.is_file() {
            fs::copy(&from, &to).unwrap();
        }
    }
}

struct Server {
    dir: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Server {
    fn start_with_map(_name: &str, db: PathBuf, dir: PathBuf) -> Self {
        let mut cmd = Command::new(common::swan_beside_tools());
        cmd.arg("serve")
            .arg(&db)
            .env_remove("SWAN_GOOSE_SERVE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn swan serve");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut srv = Self { dir, child, stdin: Some(stdin), stdout, next_id: 1 };
        let init = srv.rpc(
            "initialize",
            Some(json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "swan-edit-test", "version": "0"}
            })),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "swan", "init reply: {init}");
        srv.notify("notifications/initialized");
        srv
    }

    fn start_tiny_ts(name: &str) -> (Self, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("swan-edit-sym-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = repo_root();
        let db = dir.join("swan.db");
        fs::copy(root.join("rust/tests/data/tiny-ts.swan.db"), &db).unwrap();
        let copied = dir.join("tiny-ts");
        copy_dir(&root.join("fixtures/tiny-ts"), &copied);
        let copied = copied.canonicalize().unwrap();
        sqlite_exec(
            &db,
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('root', ?)",
            &[copied.to_str().unwrap()],
        );
        // Refresh files mtime/hash on the copied fixture? tiny-ts.swan.db has original fixture mtimes;
        // copying updates mtimes, so remap with Rust `swan map` to keep fresh hashes/mtimes!
        let out_dir = dir.join("map");
        let map_status = Command::new(common::swan_beside_tools())
            .arg("map")
            .arg(&copied)
            .arg(&out_dir)
            .env_remove("SWAN_GOOSE_SERVE")
            .status()
            .expect("run swan map");
        assert!(map_status.success(), "swan map tiny-ts failed");
        let mapped_db = out_dir.join("swan.db");
        let srv = Self::start_with_map(name, mapped_db.clone(), dir);
        (srv, copied, mapped_db)
    }

    fn start_mapped_fixture(name: &str, fixture_rel: &str) -> (Self, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("swan-edit-sym-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = repo_root();
        let copied = dir.join("repo");
        copy_dir(&root.join(fixture_rel), &copied);
        let copied = copied.canonicalize().unwrap();
        let out_dir = dir.join("map");
        let status = Command::new(common::swan_beside_tools())
            .arg("map")
            .arg(&copied)
            .arg(&out_dir)
            .env_remove("SWAN_GOOSE_SERVE")
            .status()
            .expect("run swan map");
        assert!(status.success(), "swan map {fixture_rel} failed");
        let db = out_dir.join("swan.db");
        let srv = Self::start_with_map(name, db.clone(), dir);
        (srv, copied, db)
    }

    fn rpc(&mut self, method: &str, params: Option<Value>) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = match params {
            Some(p) => json!({"jsonrpc": "2.0", "id": id, "method": method, "params": p}),
            None => json!({"jsonrpc": "2.0", "id": id, "method": method}),
        };
        let stdin = self.stdin.as_mut().expect("stdin still open");
        serde_json::to_writer(&mut *stdin, &msg).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).unwrap();
            assert!(n > 0, "server closed before replying to id {id}");
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let reply: Value = serde_json::from_str(trimmed).unwrap();
            if reply.get("id").and_then(|v| v.as_i64()) == Some(id) {
                return reply;
            }
        }
    }

    fn notify(&mut self, method: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        serde_json::to_writer(&mut *stdin, &json!({"jsonrpc": "2.0", "method": method})).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn call_tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let r = self.rpc("tools/call", Some(json!({"name": name, "arguments": args})));
        let res = &r["result"];
        let is_err = res["isError"].as_bool().unwrap_or(false);
        let text = res["content"][0]["text"].as_str().unwrap_or("").to_string();
        (is_err, text)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn replace_insert_and_rename_without_goose() {
    let (mut srv, repo, _db) = Server::start_tiny_ts("ts");

    // 1. replace_symbol_body
    let (err, txt) = srv.call_tool(
        "replace_symbol_body",
        json!({
            "name_path": "Store/add",
            "relative_path": "src/store.ts",
            "body": "add(id: string, weight = DEFAULT_WEIGHT): Item {\n    // updated\n    const item: Item = { id, weight };\n    this.items.set(id, item);\n    return item;\n  }"
        }),
    );
    assert!(!err, "replace_symbol_body failed: {txt}");
    let v: Value = serde_json::from_str(&txt).unwrap();
    assert_eq!(v["edited"], "src/store.ts");
    assert_eq!(v["line_delta"], 1);
    assert!(v["used_by"]["references"].as_i64().unwrap() > 0);
    let store_src = fs::read_to_string(repo.join("src/store.ts")).unwrap();
    assert!(store_src.contains("// updated"));

    // 2. insert_after_symbol & insert_before_symbol keep indentation & shift spans
    let (err, txt) = srv.call_tool(
        "insert_after_symbol",
        json!({
            "name_path": "Store/get",
            "relative_path": "src/store.ts",
            "body": "  has(id: string): boolean {\n    return this.items.has(id);\n  }"
        }),
    );
    assert!(!err, "insert_after_symbol failed: {txt}");
    let (err, txt) = srv.call_tool(
        "insert_before_symbol",
        json!({
            "name_path": "makeStore",
            "relative_path": "src/store.ts",
            "body": "// factory helper"
        }),
    );
    assert!(!err, "insert_before_symbol failed: {txt}");

    // Store/total must still resolve cleanly after shifts
    let (err, sym_txt) = srv.call_tool(
        "find_symbol",
        json!({"name_path_pattern": "Store/total", "include_body": true}),
    );
    assert!(!err, "find_symbol after shift failed: {sym_txt}");
    assert!(sym_txt.contains("let sum = 0;"), "shifted body mismatch: {sym_txt}");

    // 3. rename_symbol plan & conflict refusal & apply
    let (err, plan_txt) = srv.call_tool(
        "rename_symbol",
        json!({
            "name_path": "Store/total",
            "relative_path": "src/store.ts",
            "new_name": "sumWeight",
            "apply": false
        }),
    );
    assert!(!err, "rename_symbol plan failed: {plan_txt}");
    let pv: Value = serde_json::from_str(&plan_txt).unwrap();
    assert_eq!(pv["applied"], false);
    assert!(pv["sites"].as_array().unwrap().len() >= 1);

    let (err, conf_txt) = srv.call_tool(
        "rename_symbol",
        json!({
            "name_path": "Store/total",
            "relative_path": "src/store.ts",
            "new_name": "get",
            "apply": true
        }),
    );
    assert!(err, "conflict rename should fail: {conf_txt}");
    assert!(conf_txt.contains("already exists"));

    let (err, app_txt) = srv.call_tool(
        "rename_symbol",
        json!({
            "name_path": "Store/total",
            "relative_path": "src/store.ts",
            "new_name": "sumWeight",
            "apply": true
        }),
    );
    assert!(!err, "rename_symbol apply failed: {app_txt}");
    let av: Value = serde_json::from_str(&app_txt).unwrap();
    assert_eq!(av["applied"], true);
    assert!(av["files_written"].as_i64().unwrap() >= 1);
    assert!(fs::read_to_string(repo.join("src/store.ts")).unwrap().contains("sumWeight(): number"));

    // 4. Stale file refusal
    fs::write(repo.join("src/store.ts"), format!("{}\n// outside edit\n", fs::read_to_string(repo.join("src/store.ts")).unwrap())).unwrap();
    let (err, stale_txt) = srv.call_tool(
        "rename_symbol",
        json!({
            "name_path": "Store/sumWeight",
            "relative_path": "src/store.ts",
            "new_name": "totalWeight",
            "apply": true
        }),
    );
    assert!(err, "stale rename should refuse: {stale_txt}");
    assert!(stale_txt.contains("changed since the map was built"));
}

#[test]
fn rename_symbol_method_family_in_python_without_goose() {
    let (mut srv, repo, _db) = Server::start_mapped_fixture("py", "fixtures/tiny-py");
    let (err, txt) = srv.call_tool(
        "rename_symbol",
        json!({
            "name_path": "Shape/area",
            "relative_path": "shapes/__init__.py",
            "new_name": "measure",
            "apply": true
        }),
    );
    assert!(!err, "python family rename failed: {txt}");
    let v: Value = serde_json::from_str(&txt).unwrap();
    assert_eq!(v["applied"], true);
    let also = v["also_renamed"].as_array().unwrap();
    assert!(also.iter().any(|x| x.as_str() == Some("Square/area")), "missing Square/area: {v}");
    assert!(also.iter().any(|x| x.as_str() == Some("Circle/area")), "missing Circle/area: {v}");
    let shapes_src = fs::read_to_string(repo.join("shapes/__init__.py")).unwrap();
    assert!(!shapes_src.contains("def area("), "old method name remained: {shapes_src}");
    assert!(shapes_src.contains("def measure(self) -> float:"));
}

#[test]
fn rename_symbol_python_class_attr_family_without_goose() {
    let dir = std::env::temp_dir().join(format!("swan-edit-sym-{}-pyattr", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("chan.py"),
        "class Base:\n    session: str = \"\"\n\nclass Boss(Base):\n    session = \"boss\"\n    def read(self) -> str:\n        return self.session\n",
    )
    .unwrap();
    let repo = repo.canonicalize().unwrap();
    let out_dir = dir.join("map");
    let status = Command::new(common::swan_beside_tools())
        .arg("map")
        .arg(&repo)
        .arg(&out_dir)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .expect("run swan map");
    assert!(status.success(), "swan map pyattr failed");
    let mut srv = Server::start_with_map("pyattr", out_dir.join("swan.db"), dir);
    let (err, txt) = srv.call_tool(
        "rename_symbol",
        json!({
            "name_path": "Boss/session",
            "relative_path": "chan.py",
            "new_name": "login",
            "apply": true
        }),
    );
    assert!(!err, "pyattr rename failed: {txt}");
    let v: Value = serde_json::from_str(&txt).unwrap();
    assert_eq!(v["applied"], true);
    let also = v["also_renamed"].as_array().unwrap();
    assert!(also.iter().any(|x| x.as_str() == Some("Base/session")), "missing Base/session: {v}");
    let src = fs::read_to_string(repo.join("chan.py")).unwrap();
    assert!(!src.contains("session"), "old attr remained: {src}");
    assert!(src.contains("login: str = \"\""));
    assert!(src.contains("return self.login"));
}
