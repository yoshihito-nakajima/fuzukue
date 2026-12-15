---
name: literature-harness
description: Import a local search ledger, screen hits, record evidence, inspect reviews and refresh a Fuzukue literature index.
---

# Literature harness

Use the local `secretaire` executable listed in `secretaire-path.txt` in an exported skill. The standalone command `fuzukue-cards --root Corpus literature` uses the same Rust implementation. Use an explicit corpus directory without symlinks.

Keep real queries, result files, source cards, review details and generated indexes on the authorized local machine. Use invented examples for tests and reports. Never publish the corpus or send a query to an external service as part of this workflow.

```sh
secretaire research-harness literature --root Corpus status
secretaire research-harness literature --root Corpus ledger --json
secretaire research-harness literature --root Corpus compare --json
secretaire research-harness literature --root Corpus export
secretaire research-harness literature --root Corpus export --watch
```

`status` reports aggregate counts. `compare --json` emits one versioned JSON object with counts, record/search/claim fingerprints, per-claim classifications, evidence group IDs, review bases and dependency diagnostics. An incomplete basis has `basis_complete: false`. Dependency diagnostics give either command exit status 1. Malformed inputs abort loading and report the input path on stderr.

The loader reads `harness.toml`, `src/*.md`, `pool/claims/*.md`, `pool/records/*.yaml`, `search/*.yaml` and `pool/reviews.yaml` if present. Search documents may refer to a corpus-relative UTF-8 `ids_file`. Use a stable snapshot with ordinary files and directories. Input is limited to 4 MiB per file, 64 MiB total and 40,000 directory entries.

YAML supports local anchors on mappings, sequences and scalars. An alias must refer to an earlier, fully constructed node in the same document. Expanded values produce the same fingerprints, classifications and review bases as the equivalent written-out values.

YAML uses string keys, with bare `null:` read as the string key. Quote dates used in fingerprinted fields. The CLI rejects unknown or cyclic aliases, duplicate anchors, explicit tags, merge keys, multiple YAML documents in one input, invalid or duplicate keys and duplicate record IDs after expansion. Limits are 64 collection levels and 200,000 expanded events per document, including collection delimiters. Integers are limited to 4,300 input bytes and 4,300 normalized decimal digits.

The YAML allocation estimates are capped at 128 MiB per document and 512 MiB across the corpus. The corpus budget carries forward expanded trees, including decoded strings and container storage. Each alias is charged for its own expanded copy before cloning. Anchor copies, scalar normalization and container growth count while parsing the current document. Fingerprinting streams JSON and checks the space needed to sort borrowed mapping entries against the remaining budget. The estimates cover YAML storage and this working space. Input text, parser internals, and application metadata and indexes have separate memory costs.

Review entries contain `result` and `basis` under the claim ID. The basis contains the claim hash and its direct dependencies. Local record, search and claim fingerprints can resolve `ext` links. Missing or unsupported links produce diagnostics and prevent an existing review from counting as current. A new claim remains unread until it has a stored review. Classification and review status are independent.

## Search and screening

`ledger --json` lists local searches with hit counts and review totals. Use `ledger SEARCH --json` locally for the query, ID file, decisions and linked records. A hit list contains one ID per nonblank line, or JSON objects with a string or numeric `id`. The `results` list includes the IDs and any inline decisions. The separate `decisions` mapping holds choices made on the search. Import accepts at most 40,000 distinct IDs.

Use the following steps when the user authorizes recording specific results. The input files are relative to the corpus root. Prepare the search and evidence metadata in separate local files outside `search/` and `pool/records/`. Use verified source cards under `src/`. Preserve each card's title, license and terms URL.

For example, `inbox/search.yaml` can contain these fields.

```yaml
src: catalogue
date: "2026-01-01"
query: moonlight
ids_file: inbox/hits.txt
```

Import registers the ID file in place, so retain it in the corpus. Search and record IDs must be new. Screen one listed ID at a time. A second decision for the same ID is rejected. Record only evidence verified against the source and marked for inclusion.

```sh
secretaire research-harness literature --root Corpus import moon inbox/search.yaml
secretaire research-harness literature --root Corpus screen moon doi:one exclude "Outside scope"
secretaire research-harness literature --root Corpus screen moon doi:two include
secretaire research-harness literature --root Corpus record moon doi:two inbox/record.yaml
```

An evidence input such as `inbox/record.yaml` names the actual source and location.

```yaml
id: observation-1
src: paper-2
loc: p. 12
about: Moonlight in the example survey
conditions: clear skies
```

Import and record snapshot the source metadata and use the canonical search and record directories. To cite the evidence, add its ID to the relevant claim group and the search ID to `searches`. Run `compare --json` to check for unread claims, findings and stale review bases. After refresh, open **Trace evidence** in Fuzukue. Select only the requested candidates, inspect the destination conversation and proposed text, then confirm. The local commands do not send messages or create TODOs.

## Fuzukue index

`export` builds a v1 manifest and generation beside the corpus. Open the
`Corpus.fuzukue-literature.json` entry in Fuzukue Files. Use **Refresh** or
reopen the tab after a new edition is published. The foreground watcher
requires an explicit `--root` and checks the selected inputs every two seconds.
A failed refresh preserves the last published edition. Treat generation files
as immutable and keep them local.

Supply cross-corpus bindings explicitly, with paths relative to the literature
corpus's parent directory.

```sh
secretaire research-harness literature --root Corpus export --watch \
  --method method=Books/Demo --writing writing=Books/Demo/Manuscript \
  --fingerprints method=Books/Demo/fingerprints.json
```

The exporter reads only external card front matter and approved fingerprint
JSON. Approved qualified fingerprints can resolve direct `ext` links in an
exported review basis. The index includes outgoing and reverse evidence links,
missing targets and change propagation. See the
[index documentation](../../docs/literature-index.md) for native input paths,
scope rules, and the legacy comparison command.
