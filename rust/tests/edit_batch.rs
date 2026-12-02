// End-to-end checks for native Rust rewrite_pattern and atomic edit_batch without Goose.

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
    fn start_mapped(name: &str, fixture_rel: &str) -> (Self, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("swan-edit-batch-{}-{name}", std::process::id()));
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
                "clientInfo": {"name": "swan-batch-test", "version": "0"}
            })),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "swan", "init reply: {init}");
        srv.notify("notifications/initialized");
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
fn rewrite_and_atomic_batch_rollback_without_goose() {
    let (mut srv, repo, _db) = Server::start_mapped("rs", "fixtures/tiny-rs");

    // 1. rewrite_pattern plan (apply: false)
    let (err, plan_txt) = srv.call_tool(
        "rewrite_pattern",
        json!({
            "pattern": "self.$F * self.$F",
            "rewrite": "self.$F.pow(2) /* $UNBOUND */",
            "apply": false
        }),
    );
    assert!(!err, "rewrite_pattern plan failed: {plan_txt}");
    let pv: Value = serde_json::from_str(&plan_txt).unwrap();
    assert_eq!(pv["applied"], false);
    assert!(pv["count"].as_i64().unwrap() >= 1);
    let after0 = pv["edits"][0]["after"].as_str().unwrap();
    assert!(after0.contains(".pow(2) /* $UNBOUND */"), "unexpected after: {after0}");

    // 2. rewrite_pattern apply: true + subsequent symbol edit shifts cleanly
    let (err, app_txt) = srv.call_tool(
        "rewrite_pattern",
        json!({
            "pattern": "3 * self.$F * self.$F",
            "rewrite": "{\n            let r = self.$F;\n            3 * r * r\n        }",
            "apply": true
        }),
    );
    assert!(!err, "rewrite_pattern apply failed: {app_txt}");
    let av: Value = serde_json::from_str(&app_txt).unwrap();
    assert_eq!(av["applied"], true);
    assert!(av["files_written"].as_i64().unwrap() >= 1);

    // 3. edit_batch plan (insert-only -> touches.available == false; rename -> touches object)
    let (err, bplan_ins) = srv.call_tool(
        "edit_batch",
        json!({
            "edits": [{
                "op": "insert_before_symbol",
                "name_path": "Tile/area",
                "relative_path": "src/lib.rs",
                "body": "// batch note"
            }],
            "apply": false
        }),
    );
    assert!(!err, "edit_batch insert plan failed: {bplan_ins}");
    let bpv: Value = serde_json::from_str(&bplan_ins).unwrap();
    assert_eq!(bpv["applied"], false);
    assert_eq!(bpv["touches"]["available"], false);

    let (err, bplan_ren) = srv.call_tool(
        "edit_batch",
        json!({
            "edits": [{
                "op": "rename_symbol",
                "name_path": "Tile/area",
                "relative_path": "src/lib.rs",
                "new_name": "calc_area"
            }],
            "apply": false
        }),
    );
    assert!(!err, "edit_batch rename plan failed: {bplan_ren}");
    let brv: Value = serde_json::from_str(&bplan_ren).unwrap();
    assert_eq!(brv["applied"], false);
    assert!(brv["touches"].is_object());

    // 4. Atomic rollback on edit_batch(apply: true) when edit #2 fails
    let before_lib = fs::read(repo.join("src/lib.rs")).unwrap();
    let (err, fail_txt) = srv.call_tool(
        "edit_batch",
        json!({
            "edits": [
                {
                    "op": "insert_before_symbol",
                    "name_path": "Tile/area",
                    "relative_path": "src/lib.rs",
                    "body": "// should roll back"
                },
                {
                    "op": "replace_symbol_body",
                    "name_path": "NoSuchSymbol",
                    "relative_path": "src/lib.rs",
                    "body": "fn nope() {}"
                }
            ],
            "apply": true
        }),
    );
    assert!(err, "failing edit_batch should return error: {fail_txt}");
    let fv: Value = serde_json::from_str(&fail_txt).unwrap();
    assert_eq!(fv["applied"], false);
    assert_eq!(fv["failed_at"], 2);
    assert_eq!(fv["rolled_back"], true);
    assert_eq!(fv["files_restored"], 1);
    assert_eq!(fs::read(repo.join("src/lib.rs")).unwrap(), before_lib);

    // 5. Stale file refusal on rewrite_pattern(apply: true)
    let orig = fs::read_to_string(repo.join("src/lib.rs")).unwrap();
    fs::write(repo.join("src/lib.rs"), format!("{orig}\n// outside edit\n")).unwrap();
    let (err, stale_txt) = srv.call_tool(
        "rewrite_pattern",
        json!({
            "pattern": "self.$F * self.$F",
            "rewrite": "self.$F.pow(2)",
            "apply": true
        }),
    );
    assert!(err, "stale rewrite_pattern should refuse: {stale_txt}");
    assert!(stale_txt.contains("changed since the map was built"));
}

#[test]
fn rewrite_pattern_rejects_path_traversal_outside_repo() {
    let (mut srv, repo, _db) = Server::start_mapped("traversal", "fixtures/tiny-rs");
    let outside = repo.parent().unwrap().join("outside.rs");
    let orig = b"fn f() -> i32 { self.x * self.x }\n";
    fs::write(&outside, orig).unwrap();

    let (err, txt) = srv.call_tool(
        "rewrite_pattern",
        json!({
            "pattern": "self.$F * self.$F",
            "rewrite": "self.$F.pow(2)",
            "relative_path": "../outside.rs",
            "apply": true
        }),
    );
    assert!(err, "rewrite_pattern should reject ../outside.rs: {txt}");
    assert!(
        txt.contains("relative_path must stay inside the repository"),
        "expected path-traversal error, got: {txt}"
    );
    assert_eq!(fs::read(&outside).unwrap(), orig, "outside.rs was modified");

    let (err_plan, txt_plan) = srv.call_tool(
        "rewrite_pattern",
        json!({
            "pattern": "self.$F * self.$F",
            "rewrite": "self.$F.pow(2)",
            "relative_path": "../outside.rs",
            "apply": false
        }),
    );
    assert!(err_plan, "rewrite_pattern plan should reject ../outside.rs: {txt_plan}");
    assert!(
        txt_plan.contains("relative_path must stay inside the repository"),
        "expected path-traversal error on plan, got: {txt_plan}"
    );
}
