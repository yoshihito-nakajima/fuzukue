# Native Method authoring

The server's Method CLI uses Markdown cards, a YAML reading route, and local JSON review records. A route opts in with `authoring: 1` in `route/NAME/route.yaml`. The route-only reader shows the reading order on `index.html` and opens the verification graph and saved evidence on `code.html`.

## Start from a purpose

```sh
fuzukue-server research-harness method --root ./toy init
fuzukue-server research-harness method --root ./toy scaffold \
  --route counting --title 'Counting' --purpose 'Why does combining two groups of two give four?'
fuzukue-server research-harness method --root ./toy verify --route counting
fuzukue-server research-harness method --root ./toy reader --route counting
```

Run `init` once per harness. `scaffold` adds a new route directory and refuses to replace an existing route or reuse any card ID. It creates a purpose, an assumption, a claim, a proof step, a computational step, a source card and text file, a run card, and an evidence card. The drafts give you a place to write the actual argument and choose a verification command. The run starts without a command. You can add more cards and route occurrences by editing the YAML and Markdown.

| `method_role` | Existing `kind` | How to connect it |
| --- | --- | --- |
| `purpose` | `ask` | `answered_by` lists the claims that address the purpose. |
| `assumption`, `claim` | `claim` | A claim lists premises or proof steps in `requires` and support in `evidence`. |
| `proof`, `computation` | `step` | `requires` lists premises or earlier steps. `realizes` links back to the result for navigation. |
| `source` | `source` | `code_root` identifies a harness-relative source directory. Use the existing source edition and citation fields for provenance. |
| `run` | `run` | `requires` identifies the computation. `src`, `files` and `cwd` describe the inputs to the explicit `command`. |
| `evidence` | `claim` | `requires` links to the run or other supporting cards. Explain what the evidence establishes in the body. |

Card IDs are unique across the harness. Opted-in cards can live in `route/NAME/card/` alongside the existing `pool/` and `src/` layouts. A step can link any number of source ranges. Give each range a stable ID within its step.

```yaml
ranges:
  - id: add
    src: counting-source
    file: count.rs
    lines: [2, 5]
    language: Rust
  - id: explain
    src: counting-source
    file: explanation.txt
    lines: [1, 3]
    language: 'Mathematical prose / 日本語'
```

The line numbers are one-based and inclusive. Files are UTF-8. Language labels are arbitrary nonblank text. The CLI and reader use them for display, and only place commands on the explicit run path. A positional range is compared with the exact bytes previously reviewed. If lines move, inspect the excerpt and update the locator while retaining its ID. A missing file, invalid bound, missing source card, or unsafe path produces a broken range.

## Navigate and recheck

`verify --route NAME [--focus NODE]` emits a versioned JSON report. `card:ID` and `range:STEP-ID/RANGE-ID` are stable keys for reports, edits and reviews. The route-only reader uses those same keys as fragments on `code.html`. Legacy single `code` locators appear as `range:STEP-ID/legacy-code` when included in an authoring graph.

| Field | Contents |
| --- | --- |
| `nodes` | Content kind and role, file path, origin, range locator and excerpt when applicable, run state, review freshness, and next action with reasons. |
| `edges` | `from`, `to`, `field`, and a boolean `dependency`. Reverse the lookup by using `to` to find inbound links. |
| `impact` | The transitive prerequisites and dependents for `--focus`. The full graph remains in the response. |
| `diagnostics`, `route_diagnostics` | Broken links and ranges, dependency cycles, and route-specific issues such as forward references. |
| `recheck` | Node keys needing action, with prerequisites listed before the dependents that can be ordered. Consult each node's `action` and `reasons`. |
| `revision`, `layout` | The revision for recording reviews and separate revision and permutation for the reading order. |

The graph follows the selected route, its includes and ledgers, and their linked cards. Review dependencies include `requires`, `evidence`, `produced_by`, source citations and lineage, purpose-to-claim links, and source bindings for runs and ranges. Links such as `realizes` and prose mentions remain navigable. An error in the graph or route gives `verify` exit status 1. A report can still be emitted on that exit. Stale or unreviewed work is represented in the report, and unreadable route structure produces a CLI diagnostic.

`review NODE... --route NAME --revision SHA256` records an explicit acknowledgment of the inspected material in `route/NAME/reviews.json`. Take its revision from `verify`. A batch may include a node and its prerequisites. All prerequisites must be current or reviewed in the same batch, and each selected run must have a current successful record. Review writes the ledger atomically. It records that a person reviewed these inputs. Proof validity still depends on that review.

A new card or range starts as `unreviewed`. Editing a reviewed excerpt, card, dependency, or saved run makes the relevant review stale. A dependent can have stale freshness and a blocked action while a prerequisite needs work. Use `verify --focus` in either direction to see the scope, repair broken locators or dependencies, and follow the reported recheck order. Reviewing a changed prerequisite does not refresh a dependent's review. Edits elsewhere in a file keep a range current when its locator and excerpt stay the same. A run that declares the whole file as an input can still go stale.

## Edit source and reading order

- `inspect NODE --route NAME` returns the exact editable UTF-8 `content`, `path`, and `revision`. Inspecting a range opens the whole bound source file.
- `save-edit NODE --route NAME --revision SHA256 < draft` replaces the inspected content. Send the complete draft, including the Markdown front matter for cards. The CLI preserves the submitted spelling, comments and line endings and requires that the card ID, kind and role stay stable. A revision conflict calls for reopening the file. Edits can temporarily introduce unresolved graph links for `verify` to diagnose. Source edits are scoped to the harness and reject symlinks and reserved Method paths.
- `reorder --route NAME --revision SHA256 < order.json` uses `layout.revision` from `verify`. The payload is an array of `{"section": 2, "items": [3, 1, 2]}` objects. Each declared section and every item within its own section must appear exactly once. Indices are one-based and refer to `layout.base_sections`, including duplicate card occurrences. Movement between sections is an explicit edit to `route.yaml`.

`reorder` writes `route/NAME/reading-order.json` only. The declaration, item properties, dependencies, provenance and review stamps stay intact. Free routes permit forward reading references and report them as `FORWARD-OK`. Strict routes report a dependency read too early as an error. If the declared sections or items change, the reader uses the new declared order and gives a diagnostic until you submit a new permutation. Routes without `authoring: 1` continue to use their declared order and legacy formats.

## Approve a run

```sh
fuzukue-server research-harness method --root ./toy run counting-run --preview
fuzukue-server research-harness method --root ./toy run counting-run --approved-plan TOKEN
```

Set the run card's command explicitly, preferably as an argument list, and list its input files relative to its source's `code_root`. The preview shows the resolved arguments and working directory and returns a token bound to the command, executable, card and source files, declared inputs and previous record. Inspect the plan before approving it. Authored run cards require the preview token. When inputs or the previous record change, take a fresh preview. Declared input files must stay unchanged through execution. The saved record in `runs/ID.json` retains command and input provenance. The approval record also stores the resolved arguments and full digests of declared inputs.

`verify`, `inspect`, `review` and `reader` inspect local files and saved run records. They start no verification commands. The explicit run executes a local process with the user's permissions. Existing legacy run and reader entry points remain available. Full paper editions continue to use their configured translation manifest. The verification graph described here is displayed by the route-only reader.
