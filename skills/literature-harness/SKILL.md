---
name: literature-harness
description: Inspect aggregate classification and independent review status in a local literature harness. Compare native fingerprints and review bases with JSON output.
---

# Literature harness

Run the installed `fuzukue-cards` binary from the workspace containing the corpus. Use a relative corpus root, or omit `--root` when already in the corpus.

```sh
fuzukue-cards --root Corpus literature status
fuzukue-cards --root Corpus literature compare --json
```

`status` reports aggregate counts. `compare --json` emits one versioned JSON object with counts, record/search/claim fingerprints, per-claim classifications, evidence group IDs, review bases and dependency diagnostics. An incomplete basis has `basis_complete: false`. Dependency diagnostics give either command exit status 1. Malformed inputs abort loading and report the input path on stderr.

The loader reads `harness.toml`, `src/*.md`, `pool/claims/*.md`, `pool/records/*.yaml`, `search/*.yaml` and `pool/reviews.yaml` if present. Search documents may refer to a corpus-relative UTF-8 `ids_file`. Use a stable snapshot with ordinary files and directories. Input is limited to 4 MiB per file, 64 MiB total and 40,000 directory entries.

YAML uses string keys, with bare `null:` read as the string key. Quote dates used in fingerprinted fields. The parser rejects anchors, aliases, merge keys, explicit tags, multiple documents and duplicate keys. YAML limits are 64 nesting levels, 200,000 events per document, and 4,300 input bytes and normalized decimal digits per integer.

Review entries contain `result` and `basis` under the claim ID. The basis contains the claim hash and its direct dependencies. Local record, search and claim fingerprints can resolve `ext` links. Qualified references and source fingerprints are unsupported. Missing or unsupported links produce diagnostics and prevent an existing review from counting as current. A new claim remains unread until it has a stored review. Classification and review status are independent.
