// Running children sealed (eggshell): every repo is sealed; trust only adds
// the network and a few writable folders.
//
// Carried over from src/seal.goose. The toolchains a sealed child is told
// about (the rest of that file) are in rustproj.rs, where stage 2 first
// needed them.

use crate::run::{run_step_scrubbed, swan_home};
use crate::rustproj::toolchain_home;
use crate::sys;

// Strict allowlist of host environment variables passed to sealed children.
// Ambient API keys, tokens, and *_KEY / *_TOKEN / *_SECRET vars are excluded.
const SEALED_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TERM",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    // Toolchain vars needed by indexers and build tools
    "RUSTUP_HOME",
    "CARGO_HOME",
    "RUSTC",
    "CARGO",
    "JAVA_HOME",
    "GRADLE_USER_HOME",
    "GRADLE_OPTS",
    "MAVEN_OPTS",
    "M2_HOME",
    "GOPATH",
    "GOMODCACHE",
    "GOCACHE",
    "GOROOT",
    "GOPROXY",
    "GONOSUMDB",
    "GOPRIVATE",
    "DOTNET_ROOT",
    "DOTNET_CLI_HOME",
    "NUGET_PACKAGES",
    "NODE_OPTIONS",
    "NODE_EXTRA_CA_CERTS",
    "NPM_CONFIG_CACHE",
    "PYTHONPATH",
    "VIRTUAL_ENV",
    "UV_CACHE_DIR",
    "PIP_CACHE_DIR",
    "CC",
    "CXX",
    "LD_LIBRARY_PATH",
    "PKG_CONFIG_PATH",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    // Proxy vars
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    // Swan non-secret configuration
    "SWAN_HOME",
    "SWAN_SANDBOX",
    "SWAN_SPREAD_WINGS",
    "SWAN_NODE_HEAP_MB",
    "SWAN_JOBS",
    "SWAN_TRUST_BUILD",
    "EGG_REPO",
];

/// Clears `cmd`'s inherited environment and copies only `SEALED_ENV_ALLOWLIST`
/// from the host environment. Explicit per-job variables are applied after this.
pub fn apply_allowlisted_env(cmd: &mut std::process::Command) {
    cmd.env_clear();
    for &name in SEALED_ENV_ALLOWLIST {
        if let Some(val) = std::env::var_os(name) {
            cmd.env(name, val);
        }
    }
}

// Sealed by default. SWAN_SANDBOX=0 turns the seal off (indexers run the old
// way); anything else, including unset, means on.
pub fn sandbox_on() -> bool {
    sys::env(b"SWAN_SANDBOX") != b"0"
}

// Whether this process already runs inside eggshell's seal (it exports
// EGG_REPO): what it starts is sealed with it, and sealing that again would
// need namespaces the seal does not hand out (src/live.goose, inside_seal).
pub fn inside_seal() -> bool {
    !sys::env(b"EGG_REPO").is_empty()
}

// Wrap a child's argv so it runs sealed via <swan_home>/bin/eggshell:
//   eggshell <repo> <out> [--allow-net --rw <dir>...] -- <inner argv...>
// Every repo is sealed: no host writes except the map dir, no host sockets.
// Trust only loosens the seal: a trusted repo gets the network and the
// writable directories its build tools need (the repo itself for obj/ and
// build/, Cargo's home, Swan's Gradle, .NET and Go module caches); it never runs
// unsealed. The runner refuses (exit 3) if the kernel cannot seal, which
// surfaces as a failed step rather than an unconfined run.
pub fn seal_argv(inner: &[&[u8]], repo: &[u8], out: &[u8], trusted: bool) -> Vec<Vec<u8>> {
    let home = swan_home();
    let mut a: Vec<Vec<u8>> = vec![[&home[..], b"/bin/eggshell"].concat(), repo.to_vec(), out.to_vec()];
    if trusted {
        a.push(b"--allow-net".to_vec());
        let t = [&home[..], b"/.tools"].concat();
        let rw: [Vec<u8>; 6] = [
            repo.to_vec(),
            toolchain_home(b"CARGO_HOME", b".cargo"),
            [&t[..], b"/gradle-home"].concat(),
            [&t[..], b"/dotnet-home"].concat(),
            [&t[..], b"/nuget"].concat(),
            [&t[..], b"/go-mod"].concat(), // Go's module cache: a trusted repo's dependencies are fetched into it
        ];
        for dir in rw {
            a.push(b"--rw".to_vec());
            a.push(dir);
        }
    }
    a.push(b"--".to_vec());
    a.extend(inner.iter().map(|s| s.to_vec()));
    a
}

// Run one step of the map sealed when the sandbox is on (see seal_argv).
#[allow(clippy::too_many_arguments)]
pub fn sealed_run(argv: &[&[u8]], repo: &[u8], out: &[u8], trusted: bool, env: &[&[u8]], timeout_ms: i64, o: &mut Vec<u8>, e: &mut Vec<u8>) -> i32 {
    if !sandbox_on() {
        return sys::run_scrubbed(argv, repo, env, timeout_ms, o, e);
    }
    let sealed = seal_argv(argv, repo, out, trusted);
    let sealed: Vec<&[u8]> = sealed.iter().map(|s| &s[..]).collect();
    sys::run_scrubbed(&sealed, repo, env, timeout_ms, o, e)
}

#[allow(dead_code, clippy::too_many_arguments)]
pub fn sealed_step(label: &[u8], argv: &[&[u8]], repo: &[u8], out: &[u8], trusted: bool, env: &[&[u8]], timeout_ms: i64, o: &mut Vec<u8>) -> i32 {
    if !sandbox_on() {
        return run_step_scrubbed(label, argv, repo, env, timeout_ms, o);
    }
    let sealed = seal_argv(argv, repo, out, trusted);
    let sealed: Vec<&[u8]> = sealed.iter().map(|s| &s[..]).collect();
    run_step_scrubbed(label, &sealed, repo, env, timeout_ms, o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_run_scrubs_host_secret_env_vars() {
        // Verify apply_allowlisted_env strips arbitrary secret vars while keeping PATH.
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg("printf '%s|%s' \"${FAKE_SECRET_TOKEN:-}\" \"${PATH:-}\"");
        cmd.env("FAKE_SECRET_TOKEN", "xyz");
        apply_allowlisted_env(&mut cmd);
        let out = cmd.output().unwrap();
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout);
        let (secret, path) = text.split_once('|').unwrap();
        assert!(secret.is_empty(), "expected FAKE_SECRET_TOKEN to be scrubbed, got: {secret:?}");
        assert!(!path.is_empty(), "expected PATH to be preserved");

        // Verify sys::run_scrubbed also strips ambient host secret vars.
        std::env::set_var("FAKE_SECRET_TOKEN", "xyz");
        let mut o = Vec::new();
        let mut e = Vec::new();
        let code = sys::run_scrubbed(
            &[b"sh", b"-c", b"printf '%s|%s' \"${FAKE_SECRET_TOKEN:-}\" \"${PATH:-}\""],
            b"/tmp",
            &[],
            5000,
            &mut o,
            &mut e,
        );
        std::env::remove_var("FAKE_SECRET_TOKEN");
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&e));
        let run_text = String::from_utf8_lossy(&o);
        let (run_secret, run_path) = run_text.split_once('|').unwrap();
        assert!(run_secret.is_empty(), "expected FAKE_SECRET_TOKEN to be scrubbed in run_scrubbed, got: {run_secret:?}");
        assert!(!run_path.is_empty(), "expected PATH to be preserved in run_scrubbed");
    }
}
