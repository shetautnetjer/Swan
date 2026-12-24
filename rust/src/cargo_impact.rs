//! Analyze supplied Cargo metadata without running a build or executing the mapped
//! repository. Every dependency edge in the
//! supplied resolve graph is eligible, regardless of kind or target. Dependencies
//! absent from that graph, the changed package, and packages that do not depend
//! on it are excluded. Distances are minimum hop counts in the supplied graph.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};

const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
struct Metadata {
    version: u32,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    dependencies: Vec<String>,
}

#[derive(Serialize)]
struct Report<'a> {
    changed: &'a str,
    affected: Vec<AffectedPackage>,
}

#[derive(Serialize)]
struct AffectedPackage {
    id: String,
    distance: usize,
}

fn report(input: impl Read, changed: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_INPUT_BYTES {
        return None;
    }

    let metadata: Metadata = serde_json::from_slice(&bytes).ok()?;
    if metadata.version != 1 {
        return None;
    }
    let mut edges = BTreeMap::new();
    for Node { id, dependencies } in metadata.resolve.nodes {
        let mut seen = BTreeSet::new();
        if dependencies.iter().any(|id| !seen.insert(id)) {
            return None;
        }
        if edges.insert(id, dependencies).is_some() {
            return None;
        }
    }

    let affected = crate::impact::affected(&edges, changed)?
        .into_iter()
        .map(|(id, distance)| AffectedPackage { id, distance })
        .collect();
    let mut output = serde_json::to_vec(&Report { changed, affected }).ok()?;
    output.push(b'\n');
    Some(output)
}

pub fn run(id: &[u8]) -> i32 {
    let Ok(changed) = std::str::from_utf8(id) else {
        return 2;
    };
    let Some(output) = report(io::stdin().lock(), changed) else {
        return 2;
    };
    let mut out = io::stdout().lock();
    if out.write_all(&output).and_then(|_| out.flush()).is_err() {
        return 2;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::report;

    #[test]
    fn reports_reverse_dependencies_for_exact_ids() {
        let metadata = br#"{
            "version": 1,
            "resolve": {"nodes": [
                {"id": "path+file:///ws/top#1.0.0", "dependencies": ["path+file:///ws/mid#1.0.0"]},
                {"id": "path+file:///ws/mid#1.0.0", "dependencies": ["path+file:///ws/base#1.0.0"]},
                {"id": "path+file:///ws/base#1.0.0", "dependencies": []},
                {"id": "path+file:///ws/other#1.0.0", "dependencies": []}
            ]}
        }"#;
        let output = report(&metadata[..], "path+file:///ws/base#1.0.0").unwrap();
        assert_eq!(
            std::str::from_utf8(&output).unwrap(),
            concat!(
                "{\"changed\":\"path+file:///ws/base#1.0.0\",\"affected\":[",
                "{\"id\":\"path+file:///ws/mid#1.0.0\",\"distance\":1},",
                "{\"id\":\"path+file:///ws/top#1.0.0\",\"distance\":2}]}\n"
            )
        );
        assert!(report(&metadata[..], "base").is_none());

        let output = report(&metadata[..], "path+file:///ws/top#1.0.0").unwrap();
        assert_eq!(
            std::str::from_utf8(&output).unwrap(),
            "{\"changed\":\"path+file:///ws/top#1.0.0\",\"affected\":[]}\n"
        );
    }

    #[test]
    fn rejects_invalid_metadata() {
        let invalid = [
            r#"{"version":1,"resolve":{"nodes":[]}} trailing"#,
            r#"{"version":2,"resolve":{"nodes":[{"id":"pkg","dependencies":[]}]}}"#,
            r#"{"resolve":{"nodes":[{"id":"pkg","dependencies":[]}]}}"#,
            r#"{"version":1,"resolve":null}"#,
            r#"{"version":1,"resolve":{"nodes":[{"id":"pkg"}]}}"#,
            r#"{"version":1,"resolve":{"nodes":[{"id":"pkg","dependencies":[]},{"id":"pkg","dependencies":[]}]}}"#,
            r#"{"version":1,"resolve":{"nodes":[{"id":"pkg","dependencies":[]},{"id":"other","dependencies":["pkg","pkg"]}]}}"#,
            r#"{"version":1,"resolve":{"nodes":[{"id":"pkg","dependencies":["missing"]}]}}"#,
        ];
        for metadata in invalid {
            assert!(report(metadata.as_bytes(), "pkg").is_none(), "{metadata}");
        }
    }
}
