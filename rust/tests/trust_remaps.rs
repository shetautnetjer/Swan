// Verify that changing a repository's trust invalidates cached index reuse
// files on the next Rust `swan map`, while subsequent maps reuse again.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create dst dir");
    for entry in fs::read_dir(src).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_all(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy file");
        }
    }
}

fn run_swan(args: &[&Path]) -> String {
    let mut cmd = Command::new(common::swan_beside_tools());
    cmd.env_remove("SWAN_TRUST_BUILD");
    cmd.env_remove("SWAN_SANDBOX");
    for a in args {
        cmd.arg(a);
    }
    let out = cmd.output().expect("run swan");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "swan {:?} failed ({}):\n{}",
        args,
        out.status,
        combined
    );
    combined
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("rust/ under repo root")
        .canonicalize()
        .expect("canonical repo root")
}

#[test]
fn rust_map_first_map_records_trust_without_change_notice() {
    let tmp = TempDir::new("swan-trust-first");
    let repo = tmp.path.join("tiny-rs");
    let out = tmp.path.join("map");
    copy_dir_all(&repo_root().join("fixtures/tiny-rs"), &repo);

    let report = run_swan(&[Path::new("map"), &repo, &out]);
    assert!(
        !report.contains("trust changed"),
        "first map should not report trust changed:\n{report}"
    );
    let trust_file = fs::read_to_string(out.join("trust.txt")).expect("read trust.txt");
    assert_eq!(trust_file, "untrusted");
}

#[test]
fn rust_map_invalidates_reuse_caches_when_trust_changes() {
    let tmp = TempDir::new("swan-trust-remap");
    let repo = tmp.path.join("tiny-rs");
    let out = tmp.path.join("map");
    copy_dir_all(&repo_root().join("fixtures/tiny-rs"), &repo);

    // 1. Untrusted first map.
    let m1 = run_swan(&[Path::new("map"), &repo, &out]);
    assert!(!m1.contains("trust changed"), "unexpected trust changed on first map:\n{m1}");
    assert_eq!(
        fs::read_to_string(out.join("trust.txt")).expect("trust.txt after m1"),
        "untrusted"
    );

    // 2. Trust the repo, then remap without --clean.
    let _ = run_swan(&[Path::new("trust"), &repo]);
    let m2 = run_swan(&[Path::new("map"), &repo, &out]);
    assert!(
        m2.contains("trust changed since the last map (untrusted to trusted): the indexes are made again"),
        "expected trust changed notice after swan trust:\n{m2}"
    );
    assert!(
        !m2.contains("rust-analyzer scip: reused"),
        "expected rust-analyzer scip not to be reused after trust change:\n{m2}"
    );
    assert_eq!(
        fs::read_to_string(out.join("trust.txt")).expect("trust.txt after m2"),
        "trusted"
    );

    // 3. Subsequent map under the same trust reuses again.
    let m3 = run_swan(&[Path::new("map"), &repo, &out]);
    assert!(!m3.contains("trust changed"), "unexpected trust changed on m3:\n{m3}");
    assert!(
        m3.contains("rust-analyzer scip: reused") || m3.contains("nothing changed since the last map"),
        "expected reuse on m3:\n{m3}"
    );
}
