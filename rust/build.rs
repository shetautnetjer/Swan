// Builds tree-sitter and its grammars from the pinned goose-treesitter C
// sources (runtime + grammars, one shim ts_shim.c).
//
// Resolution order:
//   1. SWAN_TREESITTER_SRC
//   2. <repo>/.tools/treesitter (provisioned by scripts/fetch-tools.sh)
//   3. <GOOSE_HOME or repo/.tools/goose-home>/pkg/github.com/shetautnetjer/goose-treesitter/<TREESITTER_SHA>

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const TREESITTER_SHA: &str = "59313e9da0b9";

fn quoted(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = list;
    while let Some(a) = rest.find('"') {
        let after = &rest[a + 1..];
        let Some(b) = after.find('"') else { break };
        out.push(after[..b].to_string());
        rest = &after[b + 1..];
    }
    out
}

// The text of `key = [ ... ]` in a .build file.
fn list_of(build: &str, key: &str) -> Vec<String> {
    let at = build.find(&format!("{key} = [")).unwrap_or_else(|| panic!("treesitter.build has no {key}"));
    let body = &build[at..];
    let end = body.find(']').expect("an unclosed list in treesitter.build");
    quoted(&body[..end])
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo = manifest.parent().unwrap().to_path_buf();
    let local_ts = repo.join(".tools/treesitter");
    println!("cargo:rerun-if-changed={}", local_ts.join("treesitter.build").display());
    println!("cargo:rerun-if-env-changed=SWAN_TREESITTER_SRC");
    println!("cargo:rerun-if-env-changed=GOOSE_HOME");
    let pkg: PathBuf = match env::var_os("SWAN_TREESITTER_SRC") {
        Some(p) => PathBuf::from(p),
        None if local_ts.join("treesitter.build").is_file() => local_ts,
        None => {
            let home = env::var_os("GOOSE_HOME").map(PathBuf::from).unwrap_or_else(|| repo.join(".tools/goose-home"));
            home.join("pkg/github.com/shetautnetjer/goose-treesitter").join(TREESITTER_SHA)
        }
    };
    let build_file = pkg.join("treesitter.build");
    let build = fs::read_to_string(&build_file).unwrap_or_else(|_| {
        panic!(
            "goose-treesitter is not at {}: run scripts/fetch-tools.sh first, or set SWAN_TREESITTER_SRC",
            pkg.display()
        )
    });
    println!("cargo:rerun-if-changed={}", build_file.display());
    let mut cc = cc::Build::new();
    for inc in list_of(&build, "c_include") {
        cc.include(pkg.join(inc));
    }
    for src in list_of(&build, "c_sources") {
        let p: &Path = &pkg.join(&src);
        println!("cargo:rerun-if-changed={}", p.display());
        cc.file(p);
    }
    cc.opt_level(2).warnings(false).compile("swan_treesitter");
    for lib in list_of(&build, "c_libs") {
        println!("cargo:rustc-link-lib={lib}");
    }
}
