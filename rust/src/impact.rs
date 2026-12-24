use std::collections::{BTreeMap, HashMap, VecDeque};

/// Returns all other packages that transitively depend on `changed`.
/// Edges map each package ID to its dependency IDs.
pub fn affected(
    edges: &BTreeMap<String, Vec<String>>,
    changed: &str,
) -> Option<Vec<(String, usize)>> {
    if changed.is_empty() || !edges.contains_key(changed) {
        return None;
    }

    let reverse = reverse_edges(edges)?;
    let mut distances = HashMap::from([(changed, 0usize)]);
    let mut queue = VecDeque::from([changed]);
    while let Some(id) = queue.pop_front() {
        let distance = distances[id] + 1;
        for &dependent in reverse.get(id).into_iter().flatten() {
            if let std::collections::hash_map::Entry::Vacant(entry) = distances.entry(dependent) {
                entry.insert(distance);
                queue.push_back(dependent);
            }
        }
    }

    let mut result: Vec<_> = distances
        .into_iter()
        .filter(|(id, _)| *id != changed)
        .map(|(id, distance)| (id.to_owned(), distance))
        .collect();
    result.sort_unstable_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    Some(result)
}

// Validate the entire graph, including components unreachable from the query.
fn reverse_edges(edges: &BTreeMap<String, Vec<String>>) -> Option<HashMap<&str, Vec<&str>>> {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for (package, dependencies) in edges {
        if package.is_empty() {
            return None;
        }
        for dependency in dependencies {
            if dependency.is_empty() || !edges.contains_key(dependency) {
                return None;
            }
            reverse
                .entry(dependency.as_str())
                .or_default()
                .push(package.as_str());
        }
    }
    Some(reverse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(id, deps)| {
                (
                    (*id).to_owned(),
                    deps.iter().map(|dep| (*dep).to_owned()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn reverse_distances_handle_cycles_diamonds_and_duplicates() {
        let edges = graph(&[
            ("a", &["d"]),
            ("b", &["a", "a"]),
            ("c", &["a"]),
            ("d", &["b", "c", "a"]),
            ("unrelated", &[]),
        ]);
        assert_eq!(
            affected(&edges, "a"),
            Some(vec![("b".into(), 1), ("c".into(), 1), ("d".into(), 1),])
        );
        assert_eq!(affected(&edges, "unrelated"), Some(vec![]));
    }

    #[test]
    fn orders_by_minimum_distance_then_id() {
        let edges = graph(&[
            ("root", &[]),
            ("z", &["root"]),
            ("b", &["root"]),
            ("a", &["z", "b"]),
            ("far", &["a"]),
        ]);
        assert_eq!(
            affected(&edges, "root"),
            Some(vec![
                ("b".into(), 1),
                ("z".into(), 1),
                ("a".into(), 2),
                ("far".into(), 3),
            ])
        );
    }

    #[test]
    fn rejects_invalid_graphs_and_ids_even_when_disconnected() {
        assert_eq!(affected(&BTreeMap::new(), "a"), None);
        assert_eq!(affected(&graph(&[("a", &[])]), ""), None);
        assert_eq!(affected(&graph(&[("a", &[])]), "missing"), None);
        assert_eq!(affected(&graph(&[("a", &[]), ("", &[])]), "a"), None);
        assert_eq!(affected(&graph(&[("a", &[]), ("b", &[""])]), "a"), None);
        assert_eq!(
            affected(&graph(&[("a", &[]), ("b", &["missing"])]), "a"),
            None
        );
    }

    #[test]
    fn handles_long_chains_iteratively() {
        let mut edges = BTreeMap::new();
        edges.insert("0".to_owned(), vec![]);
        for i in 1..10_000 {
            edges.insert(i.to_string(), vec![(i - 1).to_string()]);
        }
        let result = affected(&edges, "0").unwrap();
        assert_eq!(result.len(), 9_999);
        assert_eq!(result.last(), Some(&("9999".to_owned(), 9_999)));
    }
}
