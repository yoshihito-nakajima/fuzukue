# Trace citations and research artifacts

Use `fuzukue-server research-harness source-impact` within an authorized project. A worker launcher exported with `--launcher` accepts `source-impact` directly. Bind exact files and use relative paths. Supply the bindings from the current grant or the user's project selection before accepting any references.

```sh
printf '%s\n' '{"seeds":[{"source":"lesson","locator":{"type":"section","id":"chart"}}]}' |
  fuzukue-server research-harness source-impact forward \
    --bind lesson=study:crates/fuzukue-reading/examples/references.study.md
```

- **Forward** finds known consumers of each seed. **Reverse** finds cited evidence for a consumer. A whole-slide seed in reverse reaches its evidence-bearing items. A native question selects the item named `question`. Results include the question ID on pages with a question item, the item ID in the locator, and one-based deck or source page numbers where available.
- **Record** returns current observations for the selected coordinates. Save the successful points' `current` objects in your existing review input. Capture before changing the source when possible. Recording an already changed file gives a baseline for future comparisons.
- **Recheck** compares the seeds and follows known consumers in the same operation. An `unchanged` selection can have a different whole-file revision. Affected consumers are candidates for review. Their own observed bytes may still be unchanged.

See the executable example at `scripts/examples/source-impact.sh` in the source checkout. It uses an actual one-page native evidence import, a two-page native deck with item bindings, a Study manuscript, and existing card fixtures.

For a repeatable comparison of two sections, capture their observations and prepare the next request. Run the last command after the source changes.

```sh
impact() {
  fuzukue-server research-harness source-impact "$1" \
    --bind lesson=study:crates/fuzukue-reading/examples/references.study.md \
    --allow-fingerprint lesson
}
printf '%s\n' '{"seeds":[{"source":"lesson","locator":{"type":"section","id":"chart"}},{"source":"lesson","locator":{"type":"section","id":"method"}}]}' |
  impact record > impact-observations.json
python3 -c 'import json,sys; p=json.load(sys.stdin)["report"]["points"]; json.dump({"seeds":[x["point"] for x in p],"baseline":[x["current"] for x in p]},sys.stdout)' \
  < impact-observations.json > impact-request.json
impact recheck < impact-request.json
```

## Request and results

Pass one JSON object on stdin. Each entry in `seeds` has a bound `source` ID and a v1 `locator`. Use the same `--scope ID` and `--bind ID=KIND:FILE` IDs for related operations. Without `--scope`, the scope is the same absolute-project key as `source-reference`. The project defaults to the current directory.

Optional `links` contain `dependent` (a point) and `source` (a v1 SourceReference, or a point when the citation never recorded a version). Supply them from existing card, citation and review data. For example, pair a Method `question` point with a Literature `evidence` reference returned by `source-reference`. Native trackable connections also include:

- An editable deck item to an embedded section via the reader's own explicit binding or slide fallback.
- An embedded section to the matching standalone Study ID and section ID. A legacy Study import uses the deck's Study ID and slide section when it has no embedded Study. This is an unversioned relation.
- A standalone Study section to its cited PDF page, when the exact manuscript-relative path matches a caller-supplied PDF binding. The operation never traverses paths in a document on its own.

Optional `baseline` contains saved observations, each `{"reference": SOURCE_REFERENCE, "selection": OPTIONAL_SELECTION_REVISION}`. A v1 source reference alone fits as `{"reference": SOURCE_REFERENCE}`. The `reference` holds the full file SHA-256. Keep the existing card fingerprints, evidence anchors and review bases in their original workflows. Use the returned reason and review text to point an editor at the affected location.

Existing cross-harness and historical links enter through `links`. Keep a previously cited link there when reviewing a binding removed from the current deck. Selection matching covers the named coordinate and linked fields. For review of document-wide metadata or undiscovered dependencies, use the corresponding harness checks.

Use `--allow-fingerprint ID` only when the current per-file grant also permits excerpt access. This enables a selection digest for such coordinates as a card section, Study section, slide item or Literature record. Study also checks its native excerpt rights. A Study digest covers that section's data, including its source and rights. A card section digest covers its selected body, and a slide item digest covers the native item data. Whole PDFs, whole cards and whole slides fall back to their file digest. When a projection is unavailable or permission has changed, a differing file digest gives `changed` even when the selected text might match. A comparison never returns cached or current excerpts.

`status: ok` wraps a `report` with points, traversed links and read counts. Check point and link status in the report. A link status compares its own cited revision, when recorded. The point status compares the optional observation baseline. Failure to find a file or coordinate is `missing`. Multiple matching locations or Study documents are `ambiguous`. A denied, unsafe, invalid or over-budget file is `restricted`. Unversioned links and points without observations are `unknown`. An empty list of links means **no known link in this operation**. Consult `gaps` and `unavailable` for incomplete native connections and unreadable bindings. A change during the read gives `changed` with reason `read_changed` and a retry instruction.

For chat and edit preview, call `fuzukue_server::source_reference::impact::run(&scope, &bindings, operation, request)`. Use the phase 4 `SourceScope` and exact `SourceBinding` grants. The API takes an `Operation` and a deserializable `Request`, and returns a serializable `Report` or `LookupFailure`. The CLI returns bounded validation failures as JSON and reports invalid invocation flags on stderr. Limit each operation to 64 bindings, 96 MiB of file input, 512 entries in each input list, and 4,096 candidate connections. The CLI accepts up to 256 KiB of JSON input. Files are read once per operation and parsed in memory. Trace results and observations carry scope and version context and grant no edit or approval.
