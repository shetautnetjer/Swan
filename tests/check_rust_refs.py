"""Exercise the Rust MCP server against a clean map of Swan's rust/ tree."""
import json
import subprocess
import sys


def ask(binary, database):
    child = subprocess.Popen([binary, 'serve', database], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, text=True)

    def send(idx, name, params):
        data = dict(jsonrpc="2.0", method=name, params=params)
        if idx:
            data["id"] = idx
        child.stdin.write(json.dumps(data) + "\n")
        child.stdin.flush()
        if idx:
            for line in child.stdout:
                reply = json.loads(line)
                if reply.get("id") == idx:
                    return reply["result"]
            raise RuntimeError("server closed")

    try:
        send(1, "initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                   clientInfo=dict(name="rust-refs", version="1")))
        send(None, "notifications/initialized", {})
        result = []
        for i, (name, args) in enumerate([("find_referencing_symbols", {}),
                                          ("get_callers", {"depth": 2})], 2):
            args.update(name_path="affected", relative_path="src/impact.rs")
            msg = send(i, "tools/call", dict(name=name, arguments=args))
            result.append(json.loads(msg["content"][0]["text"]))
        return result
    finally:
        child.terminate()
        child.wait(timeout=10)


def check(refs, graph):
    assert len(refs) == 1
    hit = refs[0]
    assert len(hit["references"]) == 2
    candidates = hit.get("macro_candidates", [])
    assert len(candidates) == 9, f"expected 9 additional sites, got {len(candidates)}"
    assert all(c["by_name"] and c["is_test"] for c in candidates)
    assert hit["macro_scan"] == "checked"
    assert all(c["relative_path"] == "src/impact.rs" for c in candidates)
    assert {c["line"] for c in candidates} == {81, 84, 97, 109, 110, 111, 112, 113, 115}
    assert sorted(graph["summary"]["test_files"]) == ["src/cargo_impact.rs", "src/impact.rs"]
    assert {c["name_path"] for c in graph["callers"] if c["is_test"]} == {
        "handles_long_chains_iteratively", "rejects_invalid_metadata",
        "reports_reverse_dependencies_for_exact_ids"}
    assert len(graph["callers"]) == 5
    print("2 compiler references, 9 distinct macro candidates, 3 inline callers")


if __name__ == "__main__":
    check(*ask(*sys.argv[1:]))
