# Offline literature in Fuzukue Dev

Run the exporter on the Toryo host with an operator-selected, trusted local
Python module. Both the corpus and the generated files need to be visible in the
same authorized Toryo workspace. Give the corpus a directory of its own, such as
`Lantern`, directly under the authorized workspace or a subfolder.

```sh
/usr/bin/python3 -I -B scripts/export-literature-index.py \
  --trusted-lit "$TRUSTED_LIT_PY" --project-root "$CORPUS_DIRECTORY"
```

The supplied module runs with the operator's Python permissions. Use a version
you have audited for local reads and offline operation. The exporter calls
`Project`, `classify`, `review_state` and `closure` from that file.
The application reads the resulting JSON through Toryo.

Open **File → Files**, choose the **Workspace** route, and go to the corpus's
parent folder. Open the entry marked **Literature** (its file name ends in
`.fuzukue-literature.json`) with a double-click or Enter. The index opens in a
document tab. Search with space-separated words, including Japanese substrings.
Choose Claims, Gaps, Sources or Records. Click a classification or review
status to filter, and click it again to clear that filter. Select a claim to
compare its four evidence groups. The open buttons use the right-hand pane to
display the card, the record's YAML file or a supported local original. Location text is shown with
its record so you can locate the passage in the original.

Open **Maps and routes** for the coordinate graph, region links, and authored
reading routes. Node selection narrows the displayed links. **Filter by linked
entries** intersects explicit claim and record links with the search and review
filters. **Tag filters** lets you choose one value per facet. Facets combine
with each other and with the other filters. Tag assignments use item and source
IDs and explicit claim relationships.

Add selected route sections, an entry, or a text selection to the **Reading** tab. Route
claims follow the authored order and respect the active search, map, tag, class,
and review filters. The reading tab retains the index generation, citations,
source locations, and evidence groups for each addition. Closing it discards
the session. **Export text** asks for a local destination and creates a new
file only.

After changing authoritative Markdown, YAML or TOML, run the same export
command and press **Refresh** in the literature tab. The exporter checks the
authoritative text inputs before replacing the manifest. The output lives beside
the corpus. Keep the manifest and its generation together in the authorized
workspace. Older generation directories can be removed once no open tabs still
use them. Keep generated files out of synchronization and publication.

## Index format

Version 1 uses `<directory>.fuzukue-literature.json` for the manifest and searchable
summaries. The manifest contains the format marker, version, generation,
project title and up to 20,000 ordered summaries (4 MiB total). IDs are stable
within each entry kind and project. A selection reads one detail file, bounded
at 512 KiB, from `<directory>.literature-<generation>/<ordinal / 100>/<ordinal>.json`.
Ordinals are zero-based within a generation. Refresh loads the new generation.
An oversized manifest or detail aborts export before switching generations.
Optional v1 fields list map and route summaries and facet labels. Each map and
route loads from its own 512 KiB `maps-<ordinal>.json` or
`routes-<ordinal>.json` in the same generation directory. The sidecar repeats its
document ID and generation. The exporter omits source-only diagrams and keeps
route section order when composing a selection. V1 indexes without these fields still open.

The detail includes claim Markdown, its four independent evidence groups
(supporting, opposing, null and context), source metadata and search history.
Classification and review are independent fields. Source and record entries
also work in a corpus without claims. The exporter accepts group IDs or
`{record, condition}` entries, and closure metadata keyed by ID or in lists
with `id` fields. For local originals, use project-relative filenames in the
source card's `originals` field. Supported formats are PDF, Markdown, text,
PNG, JPEG, GIF and WebP. For an indexed card or original, the exporter checks
the file's location without copying the original into the export. The UI
displays license and terms information as text.

## Verification

```sh
/usr/bin/python3 -B scripts/test-literature-index.py
cargo test --offline --locked --manifest-path crates/fuzukue/Cargo.toml \
  --features fuzukue-client --bin fuzukue-client literature
CARGO_NET_OFFLINE=true FUZUKUE_SHOT_LITERATURE=1 FUZUKUE_HARNESS_LANG=ja \
  bash scripts/shot.sh --fuzukue-client /tmp/fuzukue-literature-shots
```

The Linux scenario uses the fictional Lantern Library, compares evidence and
opens an original. Its PNGs are `literature-compare.png`, `literature-original.png`
and `literature-gaps.png`. Map and reading views add `literature-map.png` and
`literature-reading.png`. Use `FUZUKUE_HARNESS_LANG=en` for the English labels.
