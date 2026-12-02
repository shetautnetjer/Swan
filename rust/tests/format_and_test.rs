// End-to-end checks for `swan format` / `format_file` and `swan test` / `run_tests`
// without Goose forwarding.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("rust/ sits under repository root")
        .canonicalize()
        .expect("canonical repository root")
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
    fn start(name: &str, db: &Path) -> (Self, PathBuf) {
        let dir = std::env::temp_dir().join(format!("swan-fmttest-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut cmd = Command::new(common::swan_beside_tools());
        cmd.arg("serve")
            .arg(db)
            .env_remove("SWAN_GOOSE_SERVE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn swan serve");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut srv = Self { dir: dir.clone(), child, stdin: Some(stdin), stdout, next_id: 1 };
        let init = srv.rpc(
            "initialize",
            Some(json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "swan-fmt-test", "version": "0"}
            })),
        );
        assert!(init.get("result").is_some(), "initialize failed: {init}");
        srv.notify("notifications/initialized");
        (srv, dir)
    }

    fn rpc(&mut self, method: &str, params: Option<Value>) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut req = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(p) = params {
            req["params"] = p;
        }
        let line = serde_json::to_string(&req).unwrap();
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
        loop {
            let mut resp = String::new();
            let n = self.stdout.read_line(&mut resp).unwrap();
            assert!(n > 0, "server closed stdout before replying");
            let v: Value = serde_json::from_str(resp.trim()).unwrap();
            if v.get("id").and_then(Value::as_i64) == Some(id) {
                return v;
            }
        }
    }

    fn notify(&mut self, method: &str) {
        let line = serde_json::to_string(&json!({"jsonrpc": "2.0", "method": method})).unwrap();
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn call_tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let resp = self.rpc("tools/call", Some(json!({"name": name, "arguments": args})));
        let res = resp.get("result").expect("tools/call result");
        let is_err = res.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let text = res["content"][0]["text"].as_str().unwrap_or("").to_string();
        (is_err, text)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn format_file_and_run_tests_without_goose() {
    let dir = std::env::temp_dir().join(format!("swan-fmt-and-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    // 1. TypeScript fixture: format_file + CLI format + run_tests + CLI test.
    let ts_repo = dir.join("ts-repo");
    copy_dir(&repo_root().join("fixtures/tiny-ts"), &ts_repo);
    let ts_out = dir.join("ts-map");
    let map_status = Command::new(common::swan_beside_tools())
        .args(["map"])
        .arg(&ts_repo)
        .arg(&ts_out)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .unwrap();
    assert!(map_status.success(), "swan map tiny-ts failed");
    let ts_db = ts_out.join("swan.db");

    // Make src/format.ts ugly and format via CLI `swan format` and MCP `format_file`.
    let fmt_file = ts_repo.join("src/format.ts");
    let orig = fs::read_to_string(&fmt_file).unwrap();
    let ugly = orig.replace("    ", "        ");
    fs::write(&fmt_file, &ugly).unwrap();

    let cli_fmt = Command::new(common::swan_beside_tools())
        .args(["format"])
        .arg(&ts_repo)
        .arg(&ts_out)
        .arg("src/format.ts")
        .env_remove("SWAN_GOOSE_SERVE")
        .output()
        .unwrap();
    assert!(
        cli_fmt.status.success(),
        "swan format failed ({}): {}",
        cli_fmt.status,
        String::from_utf8_lossy(&cli_fmt.stderr)
    );
    let cli_fmt_out = String::from_utf8_lossy(&cli_fmt.stdout);
    assert!(
        cli_fmt_out.contains("positions in reformatted files are stale until update_map"),
        "unexpected swan format output: {cli_fmt_out}"
    );
    assert_ne!(fs::read_to_string(&fmt_file).unwrap(), ugly, "file should be reformatted");

    fs::write(&fmt_file, &ugly).unwrap();
    let (mut srv, _) = Server::start("ts", &ts_db);
    let (err, text) = srv.call_tool("format_file", json!({"relative_path": "src/format.ts"}));
    assert!(!err, "format_file failed: {text}");
    assert!(
        text.contains("positions in reformatted files are stale until update_map"),
        "unexpected format_file output: {text}"
    );
    assert_ne!(fs::read_to_string(&fmt_file).unwrap(), ugly, "file should be reformatted by MCP");

    // CLI `swan test` & MCP `run_tests` on `summary` in `src/report.ts` (reaches `src/store.test.ts`).
    let cli_test = Command::new(common::swan_beside_tools())
        .args(["test"])
        .arg(&ts_repo)
        .arg(&ts_out)
        .arg("summary")
        .env_remove("SWAN_GOOSE_SERVE")
        .output()
        .unwrap();
    let cli_test_out = String::from_utf8_lossy(&cli_test.stdout);
    assert!(cli_test_out.contains("tests that reach summary:"), "unexpected swan test output: {cli_test_out}");
    assert!(cli_test_out.contains("src/store.test.ts"), "expected store.test.ts in: {cli_test_out}");

    let (_err, text) = srv.call_tool("run_tests", json!({"name_path": "summary"}));
    assert!(text.contains("tests that reach summary:"), "unexpected run_tests output: {text}");
    assert!(text.contains("src/store.test.ts"), "expected store.test.ts in: {text}");
    drop(srv);

    // 2. Python fixture: ruff format + pytest via affected_tests (including is_impl = 1 override).
    let py_repo = dir.join("py-repo");
    copy_dir(&repo_root().join("fixtures/tiny-py"), &py_repo);
    let py_out = dir.join("py-map");
    let map_py = Command::new(common::swan_beside_tools())
        .args(["map"])
        .arg(&py_repo)
        .arg(&py_out)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .unwrap();
    assert!(map_py.success(), "swan map tiny-py failed");
    let py_db = py_out.join("swan.db");

    let py_file = py_repo.join("client.py");
    let py_orig = fs::read_to_string(&py_file).unwrap();
    let py_ugly = format!("x=1+2\n{py_orig}");
    fs::write(&py_file, &py_ugly).unwrap();

    let (mut py_srv, _) = Server::start("py", &py_db);
    let (err, text) = py_srv.call_tool("format_file", json!({"relative_path": "client.py"}));
    assert!(!err, "python format_file failed: {text}");
    assert!(text.contains("positions in reformatted files are stale until update_map"), "{text}");
    assert_ne!(fs::read_to_string(&py_file).unwrap(), py_ugly, "client.py should be reformatted");

    let (err, text) = py_srv.call_tool("run_tests", json!({"name_path": "Shape/area"}));
    assert!(!err, "python run_tests failed: {text}");
    assert!(text.contains("test_shapes.py"), "expected test_shapes.py in: {text}");
    assert!(text.contains("python tests: passed"), "expected pytest pass in: {text}");
    drop(py_srv);

    // 3. Rust fixture: mod tests inside source file.
    let rs_repo = dir.join("rs-repo");
    copy_dir(&repo_root().join("fixtures/tiny-rs"), &rs_repo);
    let rs_out = dir.join("rs-map");
    let map_rs = Command::new(common::swan_beside_tools())
        .args(["map"])
        .arg(&rs_repo)
        .arg(&rs_out)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .unwrap();
    assert!(map_rs.success(), "swan map tiny-rs failed");
    let rs_db = rs_out.join("swan.db");

    let (mut rs_srv, _) = Server::start("rs", &rs_db);
    let (err, text) = rs_srv.call_tool("run_tests", json!({"name_path": "Tile/new"}));
    assert!(!err, "rust run_tests failed: {text}");
    assert!(text.contains("src/lib.rs"), "expected Rust mod tests file in: {text}");
    assert!(text.contains("rust tests: passed"), "expected cargo test pass in: {text}");
    drop(rs_srv);

    let _ = fs::remove_dir_all(&dir);
}
