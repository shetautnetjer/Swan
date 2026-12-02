// End-to-end checks for `swan diagnostics`, `swan check`, MCP `update_map`,
// and MCP `check_errors` without Goose forwarding.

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

fn python() -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .map(|d| format!("{d}/python3"))
        .find(|p| Path::new(p).exists())
        .expect("python3 on PATH")
}

fn sqlite_query_one(db: &Path, sql: &str) -> String {
    let out = Command::new(python())
        .args([
            "-I",
            "-c",
            "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); r = c.execute(sys.argv[2]).fetchone(); c.close(); print('' if r is None or r[0] is None else r[0], end='')",
        ])
        .arg(db)
        .arg(sql)
        .output()
        .expect("run python3 sqlite3");
    assert!(out.status.success(), "sqlite query failed for {sql}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Server {
    dir: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Server {
    fn start(name: &str, args: &[&Path]) -> (Self, PathBuf) {
        let dir = std::env::temp_dir().join(format!("swan-checkers-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut cmd = Command::new(common::swan_beside_tools());
        cmd.arg("serve");
        for a in args {
            cmd.arg(a);
        }
        cmd.env_remove("SWAN_GOOSE_SERVE")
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
                "clientInfo": {"name": "swan-checkers-test", "version": "0"}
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
fn cli_diagnostics_loads_tsv_and_sets_meta() {
    let dir = std::env::temp_dir().join(format!("swan-diag-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let repo = dir.join("repo");
    copy_dir(&repo_root().join("fixtures/tiny-ts"), &repo);
    let out = dir.join("map");

    let map_status = Command::new(common::swan_beside_tools())
        .args(["map"])
        .arg(&repo)
        .arg(&out)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .unwrap();
    assert!(map_status.success(), "swan map failed");

    let tsv = out.join("diagnostics.tsv");
    fs::write(
        &tsv,
        "src/format.ts\t0\t0\t0\t5\terror\ttsc\tTS2322\tsynthetic type error\n",
    )
    .unwrap();

    let db = out.join("swan.db");
    let diag = Command::new(common::swan_beside_tools())
        .args(["diagnostics"])
        .arg(&out)
        .arg(&db)
        .env_remove("SWAN_GOOSE_SERVE")
        .output()
        .unwrap();
    assert!(
        diag.status.success(),
        "swan diagnostics failed ({}): {}",
        diag.status,
        String::from_utf8_lossy(&diag.stderr)
    );
    let stdout = String::from_utf8_lossy(&diag.stdout);
    assert!(stdout.contains("1 loaded (1 errors)"), "unexpected stdout: {stdout}");

    let dt = sqlite_query_one(&db, "SELECT value FROM meta WHERE key = 'diagnostics_time'");
    assert!(!dt.is_empty() && dt.parse::<i64>().is_ok(), "bad diagnostics_time: {dt}");
    let count = sqlite_query_one(&db, "SELECT count(*) FROM diagnostics");
    assert_eq!(count, "1");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_update_map_clean_guards_and_native_execution() {
    let dir = std::env::temp_dir().join(format!("swan-updatemap-mcp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let repo = dir.join("repo");
    copy_dir(&repo_root().join("fixtures/tiny-ts"), &repo);
    let repo = repo.canonicalize().unwrap();
    let maps = dir.join("maps");
    let out = maps.join("repo");
    let map_status = Command::new(common::swan_beside_tools())
        .args(["map"])
        .arg(&repo)
        .arg(&out)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .unwrap();
    assert!(map_status.success());

    let (mut srv, _) = Server::start("update-map", &[Path::new("--maps"), &maps]);
    let (err, text) = srv.call_tool("use_repo", json!({"path": repo.to_str().unwrap()}));
    assert!(!err, "use_repo failed: {text}");

    // 1. clean must be a boolean (validated before selection).
    let (err, text) = srv.call_tool("update_map", json!({"clean": "yes"}));
    assert!(err && text.contains("clean must be a boolean"), "got ({err}, {text})");

    // 2. clean:true requires an explicit repo root.
    let (err, text) = srv.call_tool("update_map", json!({"clean": true}));
    assert!(
        err && text.contains("clean rebuild requires an explicit repo root"),
        "got ({err}, {text})"
    );

    // 3. clean:true refuses a sub-path inside an ancestor map.
    let sub = repo.join("src");
    let (err, text) = srv.call_tool("update_map", json!({"clean": true, "repo": sub.to_str().unwrap()}));
    assert!(
        err && text.contains("clean rebuild requires repo to be the exact recorded root"),
        "got ({err}, {text})"
    );

    // 4. Normal update_map succeeds natively without Goose.
    let (err, text) = srv.call_tool("update_map", json!({}));
    assert!(!err, "update_map failed: {text}");

    // 5. clean:true with exact root succeeds natively without Goose.
    let (err, text) = srv.call_tool("update_map", json!({"clean": true, "repo": repo.to_str().unwrap()}));
    assert!(!err, "update_map clean failed: {text}");

    drop(srv);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_check_errors_untrusted_rust_skips_cargo_and_preserves_diagnostics() {
    let dir = std::env::temp_dir().join(format!("swan-checkerrors-mcp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let repo = dir.join("repo");
    copy_dir(&repo_root().join("fixtures/tiny-rs"), &repo);
    let out = dir.join("map");
    let map_status = Command::new(common::swan_beside_tools())
        .args(["map"])
        .arg(&repo)
        .arg(&out)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .unwrap();
    assert!(map_status.success());
    let db = out.join("swan.db");

    // Seed diagnostics.tsv with a prior cargo diagnostic to verify preservation when untrusted.
    let tsv = out.join("diagnostics.tsv");
    fs::write(
        &tsv,
        "src/lib.rs\t0\t0\t0\t1\terror\tcargo\tE0001\tprior saved cargo diagnostic\n",
    )
    .unwrap();
    let diag = Command::new(common::swan_beside_tools())
        .args(["diagnostics"])
        .arg(&out)
        .arg(&db)
        .env_remove("SWAN_GOOSE_SERVE")
        .status()
        .unwrap();
    assert!(diag.success());

    let (mut srv, _) = Server::start("check-errors", &[&db]);
    let (err, text) = srv.call_tool("check_errors", json!({}));
    // On an untrusted Rust-only repo, cargo & clippy are skipped so ran is empty -> error with untrusted note,
    // and saved diagnostics remain intact.
    assert!(err, "expected untrusted Rust-only check_errors to report skipped/no checker: {text}");
    assert!(
        text.contains("cargo check and clippy") || text.contains("swan trust"),
        "expected untrusted note in: {text}"
    );
    let count = sqlite_query_one(&db, "SELECT count(*) FROM diagnostics");
    assert_eq!(count, "1", "saved diagnostics should be preserved");

    drop(srv);
    let _ = fs::remove_dir_all(&dir);
}
