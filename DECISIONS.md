# Swan decisions

## 2026-10-25 — Engine split: SCIP → Goose → SQLite, served by Goose

Goose v1 has no subprocesses, so Swan cannot drive language servers the way
Serena does. Precise data comes from SCIP indexers; Goose builds the map;
SQLite stores and queries it. The coordinator's brief assumed Goose had no
JSON and proposed a TypeScript/Bun MCP layer. Goose v2026.3 ships `json`,
`read_line` and file IO, so the MCP server is the Goose binary itself: one
artifact, no extra runtime. The flattener stays in Bun because reading
protobuf in Goose buys nothing.

## 2026-10-25 — SQLite through a vendored amalgamation and a C shim

No `sqlite3.h` on the development machine and no root access, and an `extern fn` cannot
carry C pointers, so `native/swan_sqlite.c` passes databases and statements
as i64 handles and returns text by appending to Goose builders. The
amalgamation is compiled through the Goose sidecar (`src/swan.build`), which
also makes the build reproducible without system packages.

## 2026-10-25 — Serena's interface, none of its code

Serena's tools live in its GPL-3.0-or-later application (only SolidLSP is
MIT). Swan follows the tool names, arguments and name-path rules so agents
can switch between them, and copies no code or descriptions.

## 2026-10-25 — Shared row format with the bake-off

`occurrences.tsv` uses the bake-off's columns (symbol, file, 0-based
start/end line/col, def|ref). Swan adds `symbols.tsv` (signature) and
`extents.tsv` (definition spans, from SCIP's enclosing_range), which is how it
reports the symbol each reference sits inside. One difference: Swan replaces
tabs and newlines in symbol names with spaces; the bake-off escapes them.

## 2026-10-25 — Refresh by fingerprinting each file's rows

scip-typescript only reruns whole repos, so `swan refresh` takes the full
new rows, hashes each file's rows, and rewrites the files whose hash differs
(plus removed files), in one transaction. This catches files changed
indirectly by an edit elsewhere, which an edited-files list would miss.
Enclosing symbols are file-local, so unchanged files need no rework, and
symbol ids stay stable (looked up by SCIP symbol, unique index). A full build
uses the same code with every file marked changed. Cost: reading every row
(0.22 s on AEON) even when nothing changed; fine next to the 16.5 s SCIP run.

## 2026-10-26 — Language-server clients as separately compiled Goose libraries

Goose compiles whole programs, so every module added to swan adds to its
build. The live client is instead its own Goose program compiled with
`--standalone` to C and linked like SQLite: swan's build caches the compiled
C, so a core edit stays at about 4.3 s. The library's runtime is separate;
the glue starts it once (goose_init) and only slices cross. Native helpers
it calls (native/proc.c) touch no Goose runtime state, because builders from
one runtime must not be grown by the other. The server dying is reported,
never fatal, since the library runs inside swan serve. Pyright and the
TypeScript server go in the same library next (one goose_init per binary).

## 2026-10-26 — Tree-sitter as a cached Goose package, matching in Goose

The grammars are 90 MB of generated C. A Goose package's native part is
built once per C compiler and cached, so they live in pkg/treesitter rather
than swan's own sidecar, whose C is rebuilt whenever any of it changes. Each
grammar source is included from a uniquely named file under grammars/,
because the package's objects are named after their sources (parser.c and
scanner.c would collide). Trees cross to Goose as flat int arrays from an
opaque handle; tree-sitter's by-value TSNode never does. Matching follows
ast-grep's default rules, found by probing ast-grep itself: target
punctuation the pattern leaves out is skipped, a pattern's last sibling may
be followed by more (an if with an else), `$X` is one named node, and a
metavariable that the grammar wraps (an expression statement) or reports as
an error still counts as one.

## 2026-10-26 — Swan's reusable parts as their own Goose packages

Goose has no package registry: a package is a git repository and a tag,
imported from the root file. SQLite, tree-sitter structural search and the
language-server client are useful beyond Swan, so they are goose-sqlite,
goose-treesitter and goose-lsp under shetautnetjer, MIT. The two packages
build their C once per compiler in Goose's cache; goose-lsp is a submodule
because Swan compiles it standalone (its Goose would otherwise join Swan's
whole-program build). The language adapters (rust-analyzer, pyright, the TS
and Kotlin servers) are configuration in tools/modules.json and stay in Swan.
No third-party binaries are re-hosted: kotlin-lsp, the JDK and the Android
SDK are fetched from their makers, pinned.

## 2026-10-26 — Eggs (prebuilt Goose packages) measured and parked

An "egg" would ship a Goose package's native part prebuilt (archives per OS
and CPU, an egg.toml with checksums), linked through a CMake IMPORTED
target, since Goose itself defers prebuilt binaries. The pilot built
goose-treesitter's archives (scripts/build-egg.sh on its local `egg`
branch): 11 archives, 20 MB for linux-x64, made in 2.4 s. Then the cost it
would save was measured: a clean build of a program using goose-treesitter,
the Goose runtime included, takes 8.2 s from an empty cache on 32 cores and
8.3 s pinned to 2, and 0.2 s once cached. An egg could save at most those
few seconds, once per machine, for a CMake dependency, release assets per
target and a runtime-version check. Not worth it now. The names stay for
later: an egg is a package, the nest its registry, egg.toml its manifest.
Mani's naming for per-language eggs, if tree-sitter or the language servers
are ever split by language: `python-lsp.egg`, `java.egg` and so on, one per
language. Measured for that split (2026-10-26): goose-treesitter with only
the Rust grammar builds in 2.9 s against 7.7 s for all ten, and makes a
1.4 MB program against 20.2 MB; Swan needs all ten, so it waits for a
one-language user.
Worth revisiting if Goose adds prebuilt packages itself or a target turns
out slow to compile on (a phone, a small CI runner).
## 2026-10-26 — Bounded contribution preparation

Keep the existing package APIs and repository/ref imports. Add independent
tests and explicit build evidence before proposing a larger packaging change.
SQLite and tree-sitter remain C-backed Goose packages; LSP remains a
separately generated Goose client with POSIX C helpers and external servers.
The offline Swan demo uses synthetic flattened rows and does not qualify
SCIP or live language servers. Historical comparisons are not fresh evidence.

Do not introduce a registry or new package manager. Splitting tree-sitter
grammars or changing the standalone LSP/runtime boundary would alter build
and API assumptions and needs a separate design review (docs/packages.md).

## 2026-10-27 — C# through scip-dotnet and csharp-ls

Use Sourcegraph's scip-dotnet for the C# map and csharp-ls for live errors,
both as dotnet tools under .tools with Swan's own .NET SDK, rather than
Roslyn wrappers of our own. scip-dotnet needs `dotnet restore`, which
writes the repo's obj/ folders; that is accepted as build output (the map
leaves obj/ out). It needs a solution or project at the repo root; deeper
layouts are not detected yet.

## 2026-10-31 — The map folder is the registry; no registry file

`swan serve --maps <data-root>` finds a repo's map by scanning
`<data-root>/*/swan.db` and matching the `root` each map records in its own
meta, rather than keeping a name→repo index of our own. The maps are already
the source of truth: a registry file could only disagree with them (a moved
repo, a deleted map, a renamed folder), and every disagreement would be a
bug the scan cannot have. A path inside a mapped repo resolves to the
nearest recorded root above it, so an agent asking about
`repo/src/deep/file` lands on the right map without knowing where the root
is. New maps are named for the repo's basename, with a short path hash
appended when the name is another repo's, which keeps `data/` readable as a
list of projects. Cost: one sqlite open per map per `use_repo` — nothing
next to a map build.

## 2026-10-28 — Build-running tools wait for `swan trust`

A repo's build files can run any code (cargo build scripts and proc macros,
Gradle and Maven, MSBuild through `dotnet restore`). After Codex's review of
the C# PR, Mani chose to have every tool that runs them wait until a person
trusts the repo: `swan trust <repo>` adds the repo to Swan's own data/trusted-repos
(first kept in the map folder; moved out after Greptile showed a map folder
inside the checkout could ship its own record).
Candidates in tools/modules.json carry `runs_repo_code`; the map and check
pipelines gate their own jobs the same way and report what they skipped.
SWAN_TRUST_BUILD=1 trusts every repo (tests, CI). The MCP server has no
trust tool, so a repo's contents cannot get an agent to trust it. Test
runners stay ungated: running tests is an explicit request to run the code.

## 2026-11-06 — Describe platform evidence separately from portability goals

The public README must distinguish implemented/tested Linux x86-64 behavior
from Windows, macOS, WSL2 and ARM64 targets that have not been qualified.
Goose compiler distributions or MCP compatibility alone do not establish
Swan host support. Keep machine-specific paths out of public setup
requirements and preserve the existing installation and package boundaries.
The platform work in `docs/packages.md` is a proposal pending approval;
this decision authorizes accurate documentation, not a new platform port.
The live-Python trust fix is already in source and the inspected installed
Linux executable; no redundant rebuild is required to document it.

## 2026-11-06 — Approve a Linux package and portable existing skill

The user approved the PRD/HLD in `docs/packages.md` for implementation and
testing in CUA. Preserve the existing executable-relative tree and trust
storage. Build a candidate archive and standalone Python installer for a new
user-owned Linux x86-64 prefix; `core` avoids optional runtime downloads,
and `python-typescript` selects the existing frozen npm tools plus compatible
system or pinned private Node/Bun. System Python remains an explicit prerequisite.

Reuse `skills/swan-code-check/` and its corpus, removing machine/personal
defaults. Add read-only dependency reporting and keep automatic trust grants,
global system changes, agent configuration changes, upgrades, new registries
and platform ports out of this milestone. Both build-header defects are fixed
in their owning sources; Swan pins the corrected SQLite commit rather than
patching a compiler cache. A release export needs a clean source revision,
binary-bound build receipt, checksums and third-party notices. The receipt is
an attestation; real installation/runtime checks and independent review are
required separately. Public release publication and production replacement
are separate actions, not implied by the candidate build.

## 2026-11-06 — Approve ordered improvements and reviewed source merges

The owner approved the sequence and acceptance checks described in
`docs/improvements-2026-11-06.md`, including tests and merging when ready.
Keep focused changes in their owning repositories and preserve active
installations, trust/configuration and package identities. Investigate and
measure before introducing a new language adapter or changing architecture.

## 2026-11-06 — Bound concurrent-map guarantees to tested operations

Keep SQLite and the existing map pipeline. The stage 3 candidate in Swan
PR #15 serializes `map`/`index`/`refresh` using an OS advisory lock on a stable
adjacent lockfile, covering shared intermediate output as well as publication.
Preserve that file after release; its existence does not indicate ownership.
Resolve parent-directory aliases, refuse database-file symlink writes, and
inherit writer descriptors into indexer/flattener children so a parent death
does not release ownership while those children still write.

Use request-scoped database snapshots for the read-only whitelist and reopen
the selected path before subsequent requests. A complete old/new answer or
an explicit contention failure is acceptable; seamless concurrency is not
promised. Preserve source freshness checks because database snapshots do not
freeze on-disk source. Other stateful operations and saved trust-list updates
remain outside this contract and require coordination. No Windows/macOS,
network-filesystem or power-loss guarantee follows from the Linux tests.
See `docs/concurrency.md` for the qualified `ef03ba0` binary and test scope;
PR #15 is still open, and qualification does not authorize host replacement.

For Goose-language work, investigate the existing official grammar/compiler
server before proposing an adapter. The successful v2026.3 LSP probe only
confirms an entrypoint; grammar/live/semantic-map acceptance remain distinct.
Stage 5 measurements now support retaining the correctness change and
existing reuse without additional optimization: database loading took 6–23 ms,
reported indexer work 388–766 ms, and the reader median increased by only
0.082385 ms in the bounded 50,000-row fixture. Mapping equality and query
answers passed. These measurements do not justify a new backend, daemon,
parser, package split or speculative performance change; see
`docs/improvements-2026-11-06.md` for fixture scope and exact observations.

## 2026-11-06 — Release completed jobs while retaining failed-child ownership

Superseding the close-only successful-release behavior of the earlier stage-3
candidate, use `swan_writer_complete` only after successful cooperating jobs
and map publication. Explicit `LOCK_UN` releases inherited copies held by idle
build servers. Failure/timeout uses close-only `swan_writer_unlock`, while
abrupt termination relies on OS descriptor cleanup; surviving child writers
retain ownership. This does not promise protection against tools that report
success before finishing shared output. Preserve the automated implementation
at `8223ea6`, retain the lock-entry symlink refusal added in `5d41596`,
and independently qualify that final source.

Keep repository discovery fail-closed on busy/locked maps: an unreadable root
could be a nearer match than a readable ancestor. Keep the advisory lock's
owned/trusted-directory boundary explicit rather than claiming cross-user
isolation. For dependency/configuration changes, the skill must select its
fresh map through a private registry or exact-database CLI query; creation time
does not determine map selection. See the review-completion receipt and
`docs/concurrency.md` for final evidence and remaining limits.

## 2026-11-06 — Explicit per-request map selection policy

Following the independent optimization review, the user authorized the
recommended first implementation and pull request. Add optional boolean
`build` to all repository-selecting MCP tools, preserving omitted/true
behavior while honoring false on the common selection path. Reject supplied
nonbooleans, including null, before selection/reopening/tool effects. This
corrects the earlier skill assumption that `use_repo(build:false)` could
constrain subsequent ordinary `repo` calls.

Keep existing root-selection, snapshot, trust and explicit-tool semantics.
The control is not a general read-only mode; warm-up and explicit writes
retain their own effects. Older schemas require the exact-database or
controlled persistent-session fallback. See `docs/request-build-policy.md`.

Keep cache publication/recovery, test-path deduplication, skipped-check
diagnostic preservation, broader skill evaluation and performance work in
separate changes, as recommended by the review. No library upgrade, database
replacement, new service or installed-binary update is part of this PR.

## 2026-11-14 — Storage stays one SQLite file per repo; no vectors yet

Measured, not assumed. The user asked to try PGlite, SQLite and Postgres. The
same real maps (click, requests, ky, express, fzf and aeon-herdr, ~830k
occurrences) went into one SQLite file per repo, PGlite with one partition per
repo, and Postgres 16 with one partition per repo, in a throwaway 4 GB box.
Pass criteria were written before the run. All three passed every correctness
check: load, a refresh of 10% of files, removing a repo, and 14 cross-repo
questions with identical answers.

SQLite was fastest at everything: refresh 0.21 s against 0.58 s (Postgres) and
0.80 s (PGlite); cross-repo questions 14 ms against 55 ms and 340 ms; removing
a repo is deleting a file. It also used the least disk (225 MB against about
425 MB) and memory; PGlite peaked at 3.5 GB of the box's 4 GB. Cross-repo
questions work in SQLite by attaching each repo's file.

Vectors (local bge-small model, sqlite-vec, pgvector and PGlite's pgvector,
identical results) found the right file in the top 5 for 19 of 20 fuzzy
questions; keyword search found 18 to 19. That is under the 20-point bar set
beforehand, so no vector store is added. Vectors did pick the right file first
more often (12 against 9 to 11), so the next test is fuzzy questions on a large
repo, written by someone other than the session that built the search text.

Full numbers and the test code: the user's lab folder
`aya/projects/developmental-lab/swan-storage-test-20261114/` (RESULTS.md,
CRITERIA.md, box/). This supersedes the reasoning-only storage pick in
`docs/modular-design.md`, which reached the same answer.

## 2026-11-14 13:25 PT — A refresh reruns an indexer only when code changed

Pick #1 from the Understand-Anything and rea study. The user's question was
whether this belongs in Swan, a separate watcher for Brain, or a Rust core;
the answer that settled it (his "Yes", 12:57 PT) was where the time goes: on
rea's full map scip-typescript took 47 of 56 s and Swan's own steps about 8 s.
So the saving is in not running the indexer, wherever the code lives.

What changed: reuse used to key each file by size and mtime, so any save
reran its indexer, and on rea TypeScript is one whole-program job (the other
languages take all eight slots, so it is not split into chunks). Now each
file is stamped by its content (src/change.goose). TypeScript, JavaScript and
Python are stamped by their syntax tree with plain comments and layout left
out; other languages, and files that do not parse cleanly, by their bytes.
Comments indexers read stay in: doc comments become symbol docs, `@jsx` and
`@ts-` pragmas change how code resolves, and Python `# type:` comments are
read by pyright. C and C++ are bytes-only for now because scip-clang may read
ordinary comments too and the flattener reads C text for bodies.

A cosmetic edit leaves the indexed rows at old positions, so Swan keeps each
indexed text (map folder `texts/`, about the code's size) and moves the rows
token by token, as edit.goose does after Swan's own edits. The flattener now
reads the indexed text, not the current one, for rows it keeps
(markImports, cBodies, rustMacroUses), and says which index each document
came from (documents.tsv). When Swan does not know which text a file's rows
match (it changed while the indexers ran, or the copy is gone), that file is
reindexed in the same map: "unknown" is never treated as fresh.

Pass criteria, written before the run: a comment/format edit runs no
indexer and the map equals a fresh build of the edited repo; a doc comment,
a real change and a Python indent change do run the indexer and also equal a
fresh build (tests/cosmetic_check.sh, 23 checks). Measured on a private copy
of rea, unsealed on both sides (SWAN_SANDBOX=0: the seal cannot bind-mount
from the root shell used), same machine, one run each:

| Refresh | Before | After |
|---|---|---|
| full map | 57.2 s | 65.3 s (first run stamps and copies every file) |
| nothing changed | 5.7 s | 5.7 s |
| comment added to one .ts file | 51.3 s | 5.7 s |
| that file reformatted | 52.1 s | 5.7 s |
| real code added to it | 51.3 s | 52.0 s |
| comment added to one .py file | 6.0 s | 5.7 s |
| real code added to it | 5.8 s | 5.9 s |

On rea, comment and spacing edits to 40 files at once (30 TypeScript, 10
Python) left the map's rows for those files equal to a fresh map of the same
text, twice: 17,817 rows in a first run (where four of the TypeScript files
were stamped by bytes, so scip-typescript ran), and 19,724 rows in a second
run on files that all parse, after the refresh (7.7 s, no scip-typescript)
and one more refresh on top. None differed. Limit seen there: 213 of rea's TypeScript
files (about 3%) do not parse cleanly with Swan's tree-sitter TypeScript
grammar (which syntax trips it was not checked), so they are stamped by
bytes and any edit to one of them still reruns scip-typescript.

Not done here, and worth doing next: (1) a real TypeScript change on rea
still reruns the whole program; the existing "layer" path (index only the
changed files and their users) works only in chunk mode, and rea never gets
chunks. (2) About 4.4 s of every rea refresh, even with nothing changed, is
the flattener rerunning because scip-java fails on rea's Java files without a
build tool and is retried every map.

## 2026-11-14 14:10 PT — A real TypeScript edit reindexes only the changed files and their users

Phase 2 of the incremental reindex ("Build phase 2", the user, after phase 1
merged). Swan already had the mechanism: in chunk mode an edit is indexed as
a layer of just the changed files and the files that use them (by the last
map), over the kept chunks. rea never got chunks, because its Python, Java
and C take all eight job slots, so every code edit reran the whole program.

What changed, all in src/pipeline.goose's TypeScript planning:

- A project of 200 or more TypeScript/JavaScript files (`SWAN_TS_LAYER_MIN`)
  with no slot to split into runs as one chunk of all its files, so the
  layer path applies. Smaller projects keep the one whole run.
- `tsc --listFilesOnly` exits 1 on a repo whose node_modules are not
  installed (rea: "Cannot find type definition file for 'node'") but still
  lists the files; that listing is now used. Only tsc's own error exits
  (1, 2) with files in the listing count, not a timeout or crash.
- Chunks hold tsc's root files only, in the config's order (from
  `tsc --showConfig`). --listFilesOnly also lists every file the roots
  import, wherever it is; on rea that took in 118 .mts and .d.mts files
  outside its tsconfig's include, which a whole run does not index, and
  its order (the order tsc reached files) changed how scip-typescript
  numbers properties of inferred types. A first rea check found 55,561
  differing rows from these two; this was already true of split mode
  (AEON) and is fixed for both. The kept tsc list is keyed anew ("roots"),
  so a list from an earlier Swan is not reused.
- Those imported non-root files are still stamped, as shared inputs like
  the config and declarations: an edit to one reruns every chunk, since a
  layer cannot hold a file that is not a root (caught in review of PR 30).

Pass criteria, written before the run: a code edit on rea runs a layer, not
the whole program; the map after edits equals a fresh build of the edited
repo apart from rows that also differ between two fresh builds (scip-clang
picks and type-print order); tests/layer_check.sh (31 checks, one-chunk and
split modes, each map compared with a fresh build in one whole run) passes,
and fails on the old planner.

Measured on a private copy of rea, unsealed on both sides (SWAN_SANDBOX=0,
as for phase 1), one run each. Before is the phase-1 build:

| Refresh | Before | After |
|---|---|---|
| full map | 64.1 s | 65.9 s (adds tsc's file list, 3.3 s) |
| nothing changed | 5.7 s | 5.7 s |
| new export in one .ts file (3 users) | 52.6 s | 6.6 s (layer of 4 files, 1.1 s) |
| new export in a file 38 others use | 53.2 s | 7.3 s (layer of 39 files, 1.9 s) |
| nothing changed again | 5.6 s | 5.8 s |

After both edits the layered map differs from a fresh build of the same
text (phase-1 build, one whole run) in 88 of 1,876,863 rows (102 in an
earlier run of the same check); the phase-1 map after the same edits (whole
reruns) differs from that fresh build in 59 (22 earlier), and a fresh
one-chunk map in 29. So two whole runs already differ by tens of rows. The
rows are hover signatures that print a union's members in another order,
scip-clang's choice between duplicate C definitions, and a few references
to properties of inferred types (below).

Limits: a layer is indexed against the last map's view of every other
file, so a change that makes code in a file that used nothing from the
changed one resolve differently (a newly added global, say) shows up at
the next full run, after 6 layers or once layers cover a quarter of the
files. A layer file's reference to a property of an inferred type defined
outside the layer can get another number than the full run gave it; the
layered map differs from a one-chunk fresh map in 101 rows, these and
type-print order. About 5.7 s of every rea refresh is still Swan's own
steps and the flattener rerunning because scip-java fails on rea every map.

## 2026-11-15 12:20 PT — Swan's own steps use every core; the flattener is Rust

Asked: rebuild Swan in Rust on a branch and see whether it is faster.
Measured first (strace timeline of `swan map`, rea / Understand-Anything /
caura): 80 to 98% of a full map is the outside indexers (scip-typescript,
scip-python), which a Rust Swan would run just the same; Goose already
compiles to native code. Swan's own slow parts were three: stamping every
TS/JS/Python file on one core (6.6 s on a first rea map), the TypeScript
flattener under bun (4.4 to 6.7 s on every map that indexed anything), and
the SQLite write (3.9 s on a full rea map, left as it is).

Decided:
- Stamping runs on every core in Goose (`prestamp`, `swan stamp-worker`
  processes; `SWAN_STAMP_MODE=threads` does the same on Goose threads with
  typed queues). Not Rust: a stamp must be Goose's code_hash exactly, or
  every existing map would rebuild, and the same code in the workers makes
  content-stamps.tsv byte for byte what one core writes. Processes are the
  default because a failed worker only leaves its files to the main process.
- The flattener is Rust (native/swan-flatten, rayon), byte for byte the
  TypeScript one's output; build.sh builds it when cargo is there, and
  `SWAN_NATIVE_FLATTEN=0` keeps the TypeScript one.
- A refresh where only failed indexers ran (rea's scip-java on the PC) no
  longer reflattens the same index files (flattened-inputs.txt).

Measured in a throwaway Omarchy box (16 cores, 10 GB), rea, unsealed:

| | main | branch, 1 core | branch, 16 cores | branch, 16 threads |
|---|---|---|---|---|
| full map | 88.2 s | 74.9 s | 65.9 s | 65.5 s |
| code edit in one .ts file | 9.10 s | 3.95 s | 2.97 s | 2.73 s |
| flatten | 5.3 to 6.7 s | 1.5 s | 0.47 to 0.61 s | 0.40 s |
| stamping a first map | 7.0 s | 7.0 s | 0.60 s | 0.56 s |

scip-typescript alone took 57 to 67 s across these runs, so full-map wall
times carry about 10 s of indexer noise; the step times are the comparison.
Stamping by workers: 2: 3.6 s, 4: 1.85 s, 8: 0.98 s, 16: 0.60 s (threads
within 7%); 32 on the PC 0.48 s. A worker process costs 0.7 to 0.8 ms.
On the PC, where scip-java fails on rea, a nothing-changed refresh went
from 5.6 s to 0.57 s and a comment edit from 5.7 s to 0.65 s.

Accuracy: content stamps identical to main's in every run and mode. Maps
differ from main's in 8 to 12 of 1,880,390 rows in the box (38 on the PC,
where two runs of main differ in 30): scip-clang's choice between duplicate
C definitions, as before. Swan's checks pass with the workers on and forced
on (SWAN_STAMP_MIN=1), except mcp_smoke, structural_check and
kotlin_live_check, which fail the same way on main on the PC.

## 2026-11-16 — The seal covers every mount and hides host sockets

Found on an Omarchy (Arch, btrfs) machine, where `/home` is its own mount:
eggshell's own test failed "repo stayed read-only" and "network blocked".

- **Repo writable.** eggshell remounted only `/` read-only. Separate mounts
  (`/home`, `/tmp`, `/var`, data disks) stayed writable inside the seal, so a
  repo under `/home` could be changed by its indexer. The old README said a
  separate mount "can't be made read-only from an unprivileged user
  namespace"; that is only true for *clearing* an inherited read-only flag.
  Setting it works. eggshell now remounts every mount read-only (parents
  first) and refuses unless the repo's own mount reports `ro`.
- **Names resolved.** TCP was blocked by the network namespace, but
  `getent hosts github.com` still answered: glibc's `resolve` (and `mdns`)
  NSS modules ask systemd-resolved (or avahi) over unix sockets in `/run`,
  which a network namespace does not cut off. That is a DNS side channel out
  of the seal. Sealed runs now mount an empty read-only tmpfs over `/run`
  (and unset `XDG_RUNTIME_DIR` and the D-Bus addresses). `--allow-net`
  keeps `/run`, since a trusted build may need DNS.

The extended `eggshell/test.sh` has 13 checks; against the old runner 7
fail on this machine, against the new one all pass.

## 2026-11-16 — Seal everything; trust only loosens

Agents should never have to ask a person to trust a repo. The seal, not a
human, is what makes running a repo's build code safe.

- **Trusted runs are sealed too.** Before, `seal_argv` was used only for
  untrusted repos, so `swan trust` switched every protection off: network,
  writes anywhere in the home. Now every indexer launch is sealed; trust adds
  `--allow-net` and `--rw` grants for the repo (Gradle writes `build/`,
  dotnet `obj/`), Cargo's home and Swan's Gradle and .NET caches, through a
  new `eggshell --rw DIR`.
- **Rust needs no trust.** rust-analyzer scip (which runs build scripts and
  proc macros) runs sealed and offline (`CARGO_NET_OFFLINE`) for untrusted
  repos, with `RUSTUP_HOME`/`CARGO_HOME` passed in because the seal's HOME is
  scratch, and its target dir in the map. Cargo's home stays read-only, so a
  repo can't poison the crate cache. On a small Rust workspace the untrusted
  map went from 39 symbols (syntax only) to 825, with callers matching `rg`.
- **The map's probes are sealed.** `tsc --showConfig/--listFilesOnly` and
  the Python package probe ran unsealed with the repo as working directory;
  `python -m pip` and `python -c` would import a repo file named `pip.py` or
  `json.py`, running repo code before any trust check.
- **Still waiting for trust:** Gradle/Maven/MSBuild indexers (they need
  writable caches without cross-repo poisoning, likely an overlay over a
  shared cache, and an offline mode), `swan check`'s checkers and live
  language servers.

Two fixes the change needed, found by running the whole suite sealed:

- **Each variable once in a child's environment.** `swan_spawn` and
  `swan_run` passed Swan's entries *and then* the whole inherited
  environment, so `PATH` appeared twice. `getenv()` takes the first copy, a
  shell the last; eggshell is a shell script, so sealed runs got the host
  `PATH` without Swan's tool directories (scip-clang lost its `clang++`
  stand-in and indexed CUDA half). Inherited entries that Swan overrides are
  now dropped (`native/swan_sys.c`).
- **A private `/tmp` per sealed run.** scip-java writes to `/tmp` whatever
  `TMPDIR` says, and the seal had made `/tmp` read-only.

The test runner (`scripts/test.sh`, `set -e`) stopped at the long-standing
Rust macro failure, so nine checks after it had not run on main either; they
were run one by one for this change. `structural_check` (no `ast-grep` on
the test machine) and `kotlin_live_check` fail identically on main.

Ideas behind it: Pydantic Monty's "no ambient authority, the host grants
named capabilities", applied to OS processes, where Monty itself defers to an
OS layer.

## 2026-11-18 13:10 PT — The broad map follows the files; Swan asks before each answer

Spread-Wings' graph was rebuilt when Swan's map was newer and not
otherwise, so it was as old as the map and as slow to renew as a whole
index. With `spread-wings update` (the graph from the files that changed)
the two can part: the graph follows the files, the map stays what the
compilers last said.

Decided:

- **Two graphs beside the map.** `wings-rules.db` holds what the rules
  give, and is the one kept up to date. Swan's compiler answers go into a
  copy, `wings.db` (`compiler --into`), because an update has to redo the
  links those answers sit on. The other way, compiler answers as a layer
  that stays through an update, would be quicker after a change and is not
  built.
- **Swan asks before each answer; it keeps no watcher.** A look when
  nothing changed is 0.06 s on relate, sealed. A watcher would save that,
  and would be one more process for each repo, which some Swan has to
  start and which ends with it; with several `swan serve` on one map
  folder, which one is not obvious. To be measured before it is built.
- **Whether the copy is current is told by the rules graph's time and
  size** as Swan last left it (`wings.checked`), not by comparing times of
  the two graphs: `update` writes its file even when it finds nothing.
- **The answer says what changed** (`files_changed`), once. Swan does not
  refresh its own map from it: that runs the language tools, which is the
  agent's call (`swan map`).

## 2026-11-18 14:45 PT — A virtualenv is read, never run; a stand-in answers for its interpreter

A project's virtualenv holds what the project imports. Swan used it only
for trusted repos, because the one way it knew to use it was to put its
`bin` first on PATH, which runs the repo's python. Every other repo was
indexed against this machine's Python.

Decided:

- **Read it.** What scip-python needs from a virtualenv is two lists: the
  packages (name, version, files) and the folders to look in. Both are
  files to read: `*.dist-info` and `lib/python*/site-packages`. Nothing in
  the virtualenv has to run, so trust is not involved.
- **A stand-in interpreter, not a change to pyright.** scip-python's
  pyright learns the folders by running `python3 -c <script>`. Swan puts a
  small `python3` of its own first on that step's PATH; it runs the script
  in the machine's python3 with `sys.path` set from the virtualenv. The
  other ways were to patch the folders into Swan's copy of the bundle
  (breaks when the bundle changes) or to copy the virtualenv out of the
  repo (hundreds of megabytes).
- **The names are fixed in Swan's copy of scip-python.** Upstream names
  anything under the folder it runs in as the project, and a virtualenv
  sits there. A link or a copy outside does not help (pyright resolves
  links; a copy is the megabytes again). Five places, applied and checked
  the way the reachability memo is, and left alone when they do not fit.
- **The Python version comes from `pyvenv.cfg`**, through the same fix:
  scip-python never asks its interpreter.
- **One environment for a repo, for now.** A repo with several
  virtualenvs gets the union, the top first. One scip-python run for each
  project, as Go has one for each module, is the right shape and is not
  built: the pieces a Python repo is split into would have to follow
  project borders.
- **A trusted repo's top virtualenv is still run**, as it was. It gives
  the same names now; reading it instead is a later simplification.

## 2026-11-19 22:03 PT — Swan is carried over to Rust on a branch; Goose ships until the numbers are in

**Decision (the owner's):** carry Swan from Goose to Rust as a complete
overhaul, on branch `rust`.

**Why:** the owner chose Rust for Spread-Wings on 2026-11-18 after its trial
("I think I will stay rust": easier to build on, to carry other tools' ideas
into and to add languages to) and asked for the same for Swan.

**How:** the method that carried Spread-Wings: a bar written first
(docs/rust-port.md), the code carried line by line and not redesigned, each
stage held to the same output as the Goose build before the next is built on
it. The check suites stay as they are and judge the port from outside.

**Not decided:** when Rust becomes what is built. That is the owner's call
after stage 8, with the map hashes, the suite counts and the cost table.
Retiring the Goose sources is a change of its own.

## 2026-11-20T07:15Z — Speed in the Rust port: faster row scanning now; threads measured, and held until the port passes

**Decision (the agent's, inside the port's method; the owner can overrule
it):** while Swan is being carried over, a faster way to do the same step is
taken only when it runs on one thread and changes no byte of output.
`memchr` (finding tabs and line ends) is in. Threads are not: `rayon` for
Swan's own work on the rows, and SQLite's own sort threads, were both tried
in scratch copies, both write the same map, and both wait for the owner's
word and for stage 8, when the suite in the microVM can judge them.

**Asked by the owner (2026-11-19):** whether rayon, crossbeam "or something"
could speed things up; then rusqlite; then salsa and petgraph.

**Measured** (`swan index`, time and peak memory, medians of 7 runs on
relate and 5 on rea, turn about, one machine with 32 processors):

| | relate (742 thousand occurrences) | rea (1.5 million) |
|---|---|---|
| Goose | 1,093 ms, 346 MB | 3,835 ms, 831 MB |
| Rust, carried over | 1,065 ms, 338 MB | 3,521 ms, 795 MB |
| with memchr (in the tree) | 972 ms, 339 MB | 3,316 ms, 794 MB |
| and rayon (trial) | 839 ms, 362 MB | 3,103 ms, 840 MB |
| and SQLite's sort threads (trial) | 790 ms, 321 MB | 2,665 ms, 714 MB |

All five wrote the same tables on both repos, and on relate the same file
byte for byte (the time stamp aside).

**Why not threads now:**
- About 70% of `swan index` is SQLite's own work on one connection (40% is
  the nine indexes it builds at the end, timed step by step on relate). A
  thread crate reaches only the rest.
- A whole map is minutes of indexers; `index` is about a second of it.
- Threads behave differently on a small machine, and until stage 8 the
  microVM suite cannot run the Rust program: nothing would judge them there.
- The rayon trial peaked 16 MB above the Goose program on relate and 9 MB on
  rea; the bar is the same or better. Smaller batches would mend it; not
  done.
- SQLite's sort threads need temporary files on disk where Swan asks for
  memory today: a new way for a map to fail.

**Looked at and not taken:**
- **crossbeam.** rayon is built on it, and Rust's own library has scoped
  threads and channels now. Nothing here needs it by name.
- **rusqlite.** A Rust layer over the same C SQLite, through the crate the
  port already calls (`libsqlite3-sys`). The same engine at the same speed;
  it would change how the code reads, not what it costs.
- **salsa.** Keeps derived facts in memory and recomputes what changed,
  inside one long-running process (rust-analyzer is built on it). Swan keeps
  its facts in SQLite on disk, across processes, and gets them from
  compilers; its "only what changed" is `refresh` and the reuse
  fingerprints. Building on salsa would be a different Swan.
- **petgraph.** Graphs held in memory. Swan's graph questions run inside
  SQLite over indexed rows with nothing loaded first (2 to 6 ms for a
  question on relate); loading 742 thousand rows for each question would
  cost more than it saves. A fit, if ever, for a long-running server or for
  Spread-Wings' graph.

**Also true:** rayon is in Swan already. `native/swan-flatten` uses it.

## 2026-11-20T09:43Z — The port's first two stages go into main; each later stage is its own pull request

**Decision (the owner's):** asked which merge he meant by "get on rust do
the merge", he chose "Rust branch into main": commit stage 1, push the
branch and merge the port so far into main.

**What it means:** `rust/`, the port's scripts (`scripts/port-*`) and its
records are on main beside the Goose program. The Goose program is still
what `scripts/build.sh` builds and what ships. Nothing builds the Rust
program but the port's own commands, and nothing installs it.

**From here:** a stage is one branch from main and one pull request, like
any other change (AGENTS.md, rule 3). The long-lived `rust` branch ends
with this merge.

**Not decided by this:** when Rust becomes what is built (after stage 8);
threads in the store; whether the slow questions are fixed in the Goose
program now or carried into Rust later; and whether a folder is matched
loosely, as now, or exactly.

## 2026-11-20T19:33Z — A bug the port finds in the program that ships is fixed now, before the port builds on it

**Decision (the owner's):** "Fix the bug now so we don't build on broken
code as we go forward." Asked whether Now in Android, read as a plain JVM
build by the Goose program, should be fixed now or after the port, the
owner chose now.

**What it means:** the fix goes into the Goose program first (it is what
ships) with a check seen failing on the Swan before it, and the same change
is carried into the Rust port, which is then judged against the fixed Goose
program. A later bug found the same way takes the same path.

**Not decided by this:** merging. The fix is its own pull request, opened
on the owner's word; merging it needs his word too.

## 2026-11-20T16:33Z — After the port: Spread-Wings in Swan, a watcher, privacy by default, and what was left out said plainly

**Direction (the owner's):** once the port is done, adopt serena-rs's
methods where they make Swan behave better; incorporate Spread-Wings into
Swan; use a file watcher (such as the `notify` crate) so the map keeps up
the way Graphify does; index everything except hidden files and what git
ignores, to keep people's information private; and spell out the areas
left untouched because of Swan's own rules, unless the owner trusts the
repo to run.

**What it means now:** nothing changes during the port, which carries Swan
over as it is (its rule: a better design is its own change afterwards).
docs/rust-port.md, "Held for after the port", has serena-rs and what of
this already exists.

## 2026-11-20T23:17Z — Stage 2 into main (#76); serena-rs stays a reference, not a part

**Decision (the owner's):** "Ok merge": #76, stage 2 of the port, merged
into main (squashed, `049fd7c`), with the microVM suite not run on it. #75
had been merged into #74's branch instead of main; #76 carried the same
tree to main, on the owner's choice.

**Asked with it:** whether the next phase brings in serena-rs or improves
its binary. As recorded, the port carries Swan as it is (stage 3 next), and
serena-rs is a reference at stage 5 for the language-server client (its
crate is MIT on crates.io). Taking its binary in would replace Swan's map
with live language-server questions, which is the design after the port
(the entry of 16:33Z), not the port. Work on serena-rs itself would be
another project; nothing is planned there.

## 2026-11-22T05:45Z — Why Rust: the ecosystem

**Reason (the owner's, in his words):** "rust has a more developed
ecosystem basically". He was asked because the port's records said it
was started on his word and did not say why.

**What was seen the same day, in a map of this repository at 8d3417a:**
every use in Swan's own Rust files is resolved by the compiler (8,663 of
8,663, none matched by name), and a language server answers for those
files in the agent's editor tool. The Goose files have no server there;
Swan indexes them with its own `goose lsp` step, the longest of a refresh
(25.6 s of 30 s).

**What it means now:** nothing changes in how the port is done. It carries
Swan over as it is, and its Rust names four libraries (libc, memchr,
libsqlite3-sys, cc): SCIP is read by hand and tree-sitter is built from
the Goose build's C, so the answers stay the same bytes. docs/rust-port.md
names crates the port could use for the language-server client at stage 5
and holds better designs for after the port; each is a change of its own,
measured.

## 2026-11-23T13:36Z — The port stops being line by line; the prover is retired; an IDE, the suite and the Goose program's rows judge it

**Decision (the owner's):** "ok lets do that", to five points put to him
the same hour:

1. The Rust written so far is kept (12,635 lines in `rust/src`, about 60%
   of Swan by lines, each part matching the Goose program).
2. What is left is no longer copied from the Goose sources line by line.
   The rest of `swan map` is finished the short way; the language-server
   client and the MCP server are built on Rust libraries.
3. The port is judged the way Swan was judged when it was made: against a
   JetBrains IDE on the trial repos and by Swan's own suite, with "the same
   rows as the Goose program" as the floor.
4. The provers (`scripts/port-prove*.py`) are no longer run or extended.
5. Sealing stays exact: what keeps a repo's build code from running unasked
   is still carried to the letter and compared.

**Why (his words, spelling corrected):** "we are writing python script
instead of making the code turn to rust and getting rid of swan working as
a goose program"; and "swan took me days to make in goose and we basically
took serena and jetbrains and turned it into goose with sql to make better
queries. i dont think it's that deep, and the holes were goose not having
the libraries or compilers that work with the languages while rust already
does".

**What was checked before he was answered:**
- Swan's first commit is 2026-10-25, and 62 of the 187 commits on main are
  from its first four days. The port had taken four days to reach about
  60%.
- The port's checking scripts were 8,477 lines beside 12,635 lines of Rust,
  3,657 of them the provers. One run of the map's prover took 66 minutes,
  and nothing else could be judged meanwhile. The 20 differences the map's
  judge showed on 2026-11-22 were all faults of the judge or of its made-up
  repos, none of the Rust.
- Matching the Goose program byte for byte shows the Rust program is no
  worse, its faults included. It cannot show it better. What Swan was
  measured against when it was built is an IDE.
- What cuts the other way: the outside indexers (scip-python,
  scip-typescript, rust-analyzer, scip-java) are run by a Rust Swan as the
  Goose one runs them (80 to 98% of a map, the entry of 2026-11-15), and
  what Swan learned about them is in the parts already carried. So nothing
  is started again.

**What this replaces:** for what is left to carry, "the code carried line
by line and not redesigned, each stage held to the same output as the Goose
build" (2026-11-19); and for the port, the proof by a prover that
docs/rust-port.md asked of each judge ("a judge is trusted once it has been
seen to fail"). AGENTS.md rule 4 stands as it is for every change to the
program that ships.

**What is given up, said plainly:** the wording of a report, the files a
map keeps beside its rows and the order of its steps are no longer held to
the Goose program's bytes where a judge does not hold them already. A
difference there is looked at, and mended or written down. The 123 cases
added to `scripts/port-map.sh` on 2026-11-22 stay without breaks.

**Settled with it, a choice of the port and not the owner's:** until the
language-server client is in Rust, the Rust `swan map` may be given the
Goose program to start for the one child it cannot run itself
(`swan lsp-index`). docs/rust-port.md says how.

## 2026-11-23T14:15Z — Swan in Rust is built its own way; the Goose program is no longer matched; SolidLSP is the way to run a language server

**Direction (the owner's, his words):** "i wouldn't try to match goose, i
would try to create your own solutions using jetbrains and serena styles
and what lsp scip exist this is why i also keep mentioning just having a
stable way by using solidlsp just like serena".

**What it changes in the entry of 13:36Z:** its third point kept "the same
rows as the Goose program" as a floor. That floor is no longer a goal. No
more work goes into matching the Goose program. The comparisons that exist
stay as they are (`scripts/port-map.sh` takes a minute) and are not
extended; a difference they show is a question to look at, not a fault to
mend. The rest of that entry stands: the Rust written so far is kept, the
provers are not run, sealing stays exact.

**What was already true when he said it:** `swan map` had just been
finished in Rust against the Goose program, 440 of 440 made-up maps the
same (STATUS.md, the same hour). SolidLSP has been in Swan since
2026-11-17, for Go alone, behind `tools/solidlsp/bridge.py`; he asked on
2026-11-21 why it was not used "for everything else", and that question
waited in HANDOFF.md for the language-server stage.

**How it is read (the working agent's reading, to be corrected by him):**
- JetBrains' style: a map built ahead by the indexers that exist (SCIP),
  stored, and asked in milliseconds. That is the map Swan has, and it
  stays.
- Serena's style: symbol tools answered by live language servers, each
  started, configured and waited for by SolidLSP.
- So the language-server stage is not a copy of Swan's own client
  (`lsp/golsp.goose`). The Rust program gets a small client that speaks to
  the bridge, and languages move onto SolidLSP one at a time, each measured
  against its JetBrains IDE before it is kept.
- SolidLSP is Python: the Rust Swan keeps a Python helper and its
  virtualenv, as Go has now. A language SolidLSP does not know (Goose, the
  shader languages) is spoken to by the same Rust client directly.

**Not decided:** which languages move first; whether a language with a SCIP
indexer also gets SolidLSP for its live answers. Both are asked of him in
HANDOFF.md.

## 2026-11-25T09:04Z — Lua and PHP are mapped through their language servers; shell and Ruby stay matched by name; a key of the Rust program's own in tools/modules.json

**The owner's words, 2026-11-25:** "ok keep going with the next languages".
The order had been put to him on 2026-11-23 and answered "anyways sure":
the languages with no indexer that were only searched or matched by name
(Ruby, PHP, Lua, shell), then live answers for the rest.

**What the working agent decided from the measure (his to overrule):**
- Lua (lua-language-server) and PHP (PHPantom) are kept. STATUS.md of this
  hour has the numbers; docs/languages-through-servers.md has each
  language's recipe and traps.
- Shell is not kept: bash-language-server gives every occurrence of a name,
  so a map from it would hold the syntax index's guesses, slower, stored as
  resolved.
- Ruby is not kept: ruby-lsp matches methods by name and takes 70 ms a
  question on a 104-file repo; Solargraph answers by type and runs the
  repo's code. Two ways on are written down and not started (the server's
  symbols with references still by name; Solargraph for a trusted repo).
- A language is given to the Rust program's map by a new key, `"map_lsp"`,
  not by `"map": "lsp"`: the Goose program reads that file too, would
  double a language's rows (its syntax index leaves out only Go) and would
  move its live answers onto the bridge untested. The architect profile was
  asked and agreed; the test it named (the Goose program with the old and
  the new file gives the same rows) was run on five fixtures and held.
- For PHP the bridge goes around SolidLSP's own request path (its launcher
  sleeps 1 s before each question). SolidLSP still starts, configures and
  stops the server.

**A departure from what was written, said plainly:** the handoff said each
language is "measured against its JetBrains IDE before it is kept". PHP is
kept on this branch on its fixture and 28 references read in the source;
PhpStorm cannot open the trial repos until the owner adds their folder to
its trusted locations. There is no JetBrains IDE for Lua here. The PhpStorm
comparison is owed before this branch merges.

## 2026-11-25T12:15Z — Live answers in the Rust program: the same server entries, one process per command, and "no errors" only from a server that could have seen the file

**The owner's words, 2026-11-25:** "continue", after "ok keep going with
the next languages". The first item of the handoff's order (PHP beside
PhpStorm, Go beside GoLand) waits on him, so the second was taken: live
answers.

**What the working agent decided (his to overrule):**
- The Rust program takes a language's live server from the `"lsp"` entries
  of tools/modules.json as they are, the ones the program that ships uses.
  Not every server goes behind SolidLSP: the bridge answers seven requests
  and reads from disk, and last week each SolidLSP launcher cost a sleep or
  a download that had to be gone around. Whether a server is direct or
  behind the bridge stays the entry's own data. The architect profile was
  asked and agreed.
- Telling a server that a file changed (so one server can answer after
  every edit) is not built yet. No command could reach it and a scripted
  server would not prove it. A second question about a changed file is
  refused instead. It is built with the server that stays running, with a
  real server's test.
- PHP gets no live entry on this branch. The architect read the bridge and
  showed its diagnostics path opens the file. Its own branch, the bridge
  first.
- `swan broke` exits 3 when it found nothing new but could not ask about a
  file. The shipped command exits 0 there. The hook reads the JSON, not the
  exit code, so it is not affected.
- The seen file keeps the shipped format. It does not record which server
  entry answered, so trusting a repo between two asks can show errors as
  new that only the other entry reports. Accepted.
- One time budget for a command, 100 s, under the hook's 120 s.
- For Rust: when rust-analyzer says its health is not ok, the errors it
  reports are passed on and an answer with no error is "not settled". The
  health field decides, not the words of its message. A first rule that
  matched the words "cargo check failed to start" missed the cold case.
- A wait made for one server that could not be run here (the Kotlin
  server's import) was not written blind.

**For the owner:** the program that ships has the fault this work found
(a Rust check that does not run reads as "nothing new"), and its hook is
silent when a file cannot be asked. Neither is changed. HANDOFF.md,
"Decisions waiting", has both.

## 2026-11-26T07:04Z — When a Rust check counts as not run: the server's two sentences, not its health flag

**The owner's word:** asked whether to mend the false "nothing new" for
Rust in the Swan that ships, he said: "i follow your recommendations,
using antigravity swarm abilities to attack and fix places you need". The
recommendation was yes.

**Decided (mine, his to overrule):** a set with no error is refused as an
answer only when rust-analyzer's status says the check did not judge the
code: "cargo check failed to start", or "Failed to run build scripts".
Errors that were found are passed on either way.

**Why not the health flag alone:** that was the rule built first, here and
in the Rust rebuild (branch rust-live-answers, 2026-11-25). In the microVM
rust-analyzer's health is "warning" for a reason that leaves cargo check
alone (no standard library sources), every clean Rust file was refused,
and two live checks failed. A machine without those sources would never
hear "clean".

**Why two sentences and not one:** on a first, cold check a failing build
script leaves only "Failed to run build scripts" in the status; "cargo
check failed to start" comes with the next check (measured on the Rust
rebuild, 2026-11-25).

**What it costs:** the rule reads rust-analyzer's wording. The pinned
version and a check with the real server guard it.

## 2026-11-26T07:04Z — The hook's note for a file it could not check: once per file and reason, and never a way to trust

**The owner's word:** asked whether the post-edit hook should say so when
it could not check a file, he said: "i follow your recommendations, using
antigravity swarm abilities to attack and fix places you need". The
recommendation was yes.

**Decided (mine, his to overrule):**
- Silence when there is no live server for that kind of file.
- Once per file, and again when the reason changes; `swan broke`
  remembers it beside the errors it has seen. Not on every edit: most
  repos are never trusted, on purpose, so for Rust that is every edit, and
  a note on every edit teaches an agent to ignore the hook or to "fix" it
  by trusting the repo. Not once per session: the Hermes plugin passes no
  session, and it would take a second state file.
- The note states the fact and what follows from it. It never prints the
  program's `why`, which names `swan trust`.
- It is not an error: PostToolUse context with exit 0, so an agent does
  not take it for a failure of its edit.

**Second opinion:** the Hermes `architect` profile chose once per file
over the other two, and asked for classes of reason instead of the raw
text, so that wording does not make a note come again.

## 2026-11-26T07:05Z — Callers the index cannot resolve: a second, marked list in get_callers

**The owner's word:** asked whether `get_callers` should add a list of
callers matched by syntax, taken from Spread-Wings and marked as such, he
said: "i follow your recommendations, using antigravity swarm abilities to
attack and fix places you need". The recommendation was yes.

**Decided (mine, his to overrule):** a separate key, never merged into
`callers` and never counted in `summary`; each site says how
Spread-Wings tied it; at most 50 with the full count; "checked": false
with the reason when Spread-Wings could not be asked, never an empty list;
distance 1 only; no switch to turn it off.

**Why a list and not a count that points at `what_touches`:** a second
call is the one an agent skips, at the moment it is judging what a change
breaks.

**Second opinion:** the Hermes `architect` profile said the same shape,
and named what not to build: distance beyond 1, any ranking or score, a
switch per language.

## 2026-11-26T07:08Z — Correction to 2026-11-25T12:15Z: a Rust check is "not run" by the server's two sentences, not by its health flag

**What that entry decided:** "no errors" only from a server that could
have seen the file, and for Rust: once the check has ended, a health other
than "ok" with no error in the file's set is not settled.

**What was seen since:** in the microVM rust-analyzer's health is
"warning" because the standard library's sources are not installed. Cargo
check runs all the same. Under that rule every clean Rust file was
refused, and two of the live suite's checks failed when the rule was put
into the program that ships (#79).

**Decided now (mine, the owner's to overrule):** in both programs a set
with no error is refused only when the status holds rust-analyzer's own
sentence for a check that did not judge the code: "cargo check failed to
start", or "Failed to run build scripts". The second is needed because a
first, cold check with a failing build script leaves only that one
(measured 2026-11-25). Errors found are passed on either way. The
principle of the entry stands; what told "could not have seen the file"
was wrong.

**What it costs:** the rule reads rust-analyzer's wording, which the first
rule was chosen to avoid. The pinned version, a test with the real server
here and a check with it in the live suite (#79) guard it.

**The owner's word for the three fixes to the program that ships** (#79,
#80, #81): "i follow your recommendations, using antigravity swarm
abilities to attack and fix places you need", 2026-11-26. Each pull
request's DECISIONS.md entry has what was decided in it.

## 2026-11-26T08:40Z — The order to a Rust Swan that agents can use

**The owner's words:** "we need to have stable working rust code that
gives agents ide awareness", asking what stands in the way. Given six
steps, he said "ok do this".

**What stands in the way (as told to him):** the Rust program has no
server for agents (all 28 tools are the Goose program's); 9,193 lines of
its Rust are on three branches, not on main, not built or installed; two
programs mean each fix twice; the early stages match the Goose program
byte for byte and the later ones do not; it still runs helpers the Goose
build makes; and nothing tests it the way an agent uses it.

**The order:** 1. the hook's reasons in the Rust `swan broke`; 2. the
Rust onto main, after a `/code-review ultra` he starts; 3. `swan serve`
in Rust, the tools that read first; 4. the server that stays running; 5.
the tools that edit and check; 6. ship it and retire the Goose program
when the suite passes against the Rust one. Each of 2 to 6 gets its own
written plan.

**How it is built (his word, 2026-11-26: "using antigravity swarm
abilities"):** an Antigravity swarm writes each change from the plan; the
lead reads it, builds it, measures and tests it outside the swarm, and
writes the records.

**Mine, his to overrule:** the read tools come before the editing ones,
because an agent can switch to the Rust server for looking while it still
edits through the Goose one; and the suite's own server checks are tried
as the judge before any new judge is written.

## 2026-11-27T11:25Z — The Rust server forwards the tools it does not have yet to the Goose server

Step 3 builds the 18 tools that read in the Rust `swan serve`. The other 10
(the edit, run and rewrite tools) are passed unchanged to a Goose `swan
serve` the Rust server starts on the same maps, until step 5 rebuilds them.
So an agent can switch its server to the Rust program now and lose no tool.
The owner chose this over a read-only Rust server on 2026-11-27 (option A
in docs/superpowers/plans/2026-11-26-rust-serve-read-tools.md). Each
forwarded tool is removed from the forward when its Rust version passes
the suite.

## 2026-11-27T13:17Z — The Rust server keeps to the MCP protocol: a call carries a handshake or its own protocol metadata

The question (owner, 2026-11-27): the Goose server answers `tools/call` sent before any `initialize`; the Rust
server (rmcp 3.12) answers it with -32602. Should the Rust server be as lenient? The owner asked for the answer
from what agents need, researched first.

What MCP is now: the 2026-07-28 revision retired the `initialize` handshake. A modern client sends a
`server/discover` probe, or nothing, and every request carries its protocol version, client capabilities and
client info in `params._meta`; a client that finds a pre-2026 server falls back to the handshake
(https://py.sdk.modelcontextprotocol.io/protocol-versions/). The revisions before it require the handshake first
(https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle).

Measured on tiny-ts:

| Request | Goose server | Rust server |
|---|---|---|
| `initialize`, then `tools/call` (every pre-2026 client) | answers | answers |
| `server/discover` (a 2026-07-28 client's probe) | -32601 method not found | answers: versions 2024-11-05 to 2026-07-28 |
| `tools/call` with 2026-07-28 `_meta`, no handshake | answers | answers |
| `tools/call` with neither | answers | -32602, naming the missing `_meta` fields |

Decided: strict, as rmcp is. Being lenient would only add an answer to the last row, a request that is neither
version of the protocol: the server would have to guess the client's version and capabilities, which the 2026
revision reads per request (to decide, for one, whether it may answer `input_required`). The known clients that
skip the handshake do it when resuming an HTTP/SSE session after a server restart (python-sdk issues #423, #2579,
Claude Code among them); Swan is served over stdio, one process per agent session, which the client starts and
initializes itself. The refusal is immediate and names what is missing, so a client that gets it wrong learns why
rather than hanging. The Rust server is also the one of the two that a current client reaches in one round trip.

The checks are unchanged: under SWAN_SERVE_BIN the harness's `mcp_open` does the handshake a client does.

## 2026-11-27T15:40Z — A verify gate in a microVM, with the repo trusted there; then a four-arm experiment

**The owner, 2026-11-27:** "build the verify gate next and run the four arm experiment after". Asked before that
whether agents should get a tool that removes trust prompts, an IDE inside a microVM, or an agent development
interface, he took Aya's recommendation: Swan's tools over MCP plus a gate that builds, type checks and tests the
agent's changes in a throwaway microVM.

**Why this first.** In "When do language servers help coding agents?" (Barber, github.com/ianbarber/lsps-for-llms)
a type checker gating submission took correct outcomes from 1 to 11 of 12 seeded defects, while language-server
tools that were only available changed nothing. SWE-agent (arXiv 2405.15793) lost 18.0% to 15.0% resolved without
lint on edit. A second opinion (2026-11-27) agreed the gate goes before mapping strangers' repos in a VM.

**What changes in the trust rule.** Inside the gate's VM the repo is trusted with no human step: it builds, fetches its
dependencies and runs its tests there, because the VM is thrown away, holds no secret and reaches no host or private
network (docs/superpowers/specs/2026-11-27-verify-gate.md has the network rule and how it was measured). On the host
nothing changes: build files run only after `swan trust`. The `swan` binary does not need a VM.

**The experiment.** 30 real changes on relate (Rust) and cobra (Go), each with tests that must pass; the same agent and
model in four arms: shell only; plus Swan's read tools; plus the verify gate; both. Each arm three times. Measured:
tasks whose hidden tests pass, tokens, wall time, human interventions (target 0).

## 2026-12-01T21:27Z — Host-enforced egress and workspace default-members in `swan-verify`

**What changed:** `scripts/swan-verify` now enforces `cua spaces egress local:<vm> --deny all` on `--offline` runs (failing closed before copying trees into the guest) instead of relying solely on in-guest `ip route blackhole`. `scripts/verify_guest.py` respects `[workspace] default-members`, omits `--all-features` unless `--cargo-all-features` is passed, sets `CARGO_PROFILE_DEV_DEBUG=0` / `CARGO_INCREMENTAL=0`, and skips Python checks when only non-Python files changed and no root Python manifest exists.

## 2026-12-24T06:18Z SWAN-RUNTIME-01
Keep the paired check opt-in. Trust the host to bind the build identity and status. Keep the proof limited to the four-field decision.

## 2026-12-24T13:42Z Snapshot-scoped package impact
Use exact Cargo IDs and reverse edges from one supplied resolve graph. Keep
the CLI read-only and separate from compiler evidence. No database service
or build is needed to answer a query. Keep Rattle's proof limited to the
four-field decision and verify graph results independently.

## 2026-12-24T14:18Z Keep unresolved Rust macro calls separate

Add bounded syntax evidence to the reference answer without promoting
guesses into resolved edges. Inspect more source when evidence is partial.
Treat the optional four-input Rattle predicate as a routing check only.
