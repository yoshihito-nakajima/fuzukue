# Local literature search profiles

Use `literature discover` to look for reading candidates in an existing Literature corpus using your own vocabulary and routes. Select the corpus and one profile file explicitly. For the built-in inhibitor search, see [the inhibitor workflow](literature-workflows.md#阻害剤の候補を文献庫から探す).

```sh
fuzukue-cards --root Library literature discover --profile profiles/epithelial.json
fuzukue-server research-harness literature --root Library discover \
  --profile profiles/bridges.json --limit 10
```

The profile path is relative to the selected root. Keep profiles in a directory such as `Library/profiles/`, alongside the corpus's `harness.toml`. The command reads the selected JSON file and the normal local Literature inputs through the corpus reader. Profile JSON has no directives for includes, commands, patterns, network access or additional input locations. The command writes its report to stdout and leaves the corpus untouched. Missing files, malformed profiles and invalid paths produce errors.

## Define vocabulary and routes

A version 1 profile contains `groups` and `routes`. A group matches when at least one of its literal terms occurs in an entry. A route matches when every group in `all` matches the same entry. Each optional `exclude` clause is itself a list of group IDs. If all groups in any one clause match, the entry is omitted from that route. For example, `[["review"], ["scale_model", "simulation"]]` excludes reviews and entries that mention both scale models and simulation.

The matcher folds case, whitespace and hyphen variants, and uses word boundaries for Latin terms. Letter and number transitions allow common variants such as `Gauge2` and `Gauge-2`. Japanese terms without ASCII letters or digits can match within unspaced text. Matching examines individual source and claim cards, records and ledger-hit metadata. It uses selected fields such as title, abstract, assay and observations, as well as card bodies and plain record value text. A ledger search query, paths and derived value keys do not contribute matches. Matches from linked sources and records stay with their original entry.

### Epithelial research

Save this synthetic example as `Library/profiles/epithelial.json`. An entry with both “epithelial organoid” and “barrier integrity” matches the first route. A review with those same terms falls under the second route.

```json
{
  "version": 1,
  "groups": [
    {"id": "model", "terms": ["epithelial organoid"]},
    {"id": "measurement", "terms": ["barrier integrity"]},
    {"id": "review", "terms": ["review article"]}
  ],
  "routes": [
    {
      "id": "measurements",
      "label": "Barrier measurements",
      "next_search_hint": "Check local assay terminology.",
      "all": ["model", "measurement"],
      "exclude": [["review"]]
    },
    {
      "id": "reviews",
      "label": "Review articles",
      "next_search_hint": "Check local review titles.",
      "all": ["model", "review"]
    }
  ]
}
```

### Bridge engineering

Save this synthetic example as `Library/profiles/bridges.json`. “Masonry bridge with a strain gauge” matches. Excluding the conjunction allows a scale model mentioned without simulation to remain a candidate.

```json
{
  "version": 1,
  "groups": [
    {"id": "structure", "terms": ["stone arch", "masonry bridge"]},
    {"id": "instrument", "terms": ["strain gauge"]},
    {"id": "scale_model", "terms": ["scale model"]},
    {"id": "simulation", "terms": ["simulation"]}
  ],
  "routes": [
    {
      "id": "instrumentation",
      "label": "Bridge instrumentation",
      "next_search_hint": "Check terms used in local load-test reports.",
      "all": ["structure", "instrument"],
      "exclude": [["scale_model", "simulation"]]
    }
  ]
}
```

## Read the report

Routes appear in profile order. For each route, `total` counts matching entries before the cap, `returned` counts displayed candidates, and `truncated` indicates that there were more matches. `next_search_hint` appears as a string when the total is zero. Output order within a route follows records, sources, claims and then ledger hits. Identifiers are stable within the corpus. Two records from the same paper remain separate entries.

Each row indicates its kind, ID, matching groups and literal terms, along with available citation and figure or section pointers. Records and claims carry source and record IDs where available. Ledger hits show their local `search_id` and screening state. The same hit ID can appear once per ledger, so two ledgers can show different decisions for one hit. A screening state of `excluded` stays visible in a matching route. Use the profile's `exclude` rules to exclude vocabulary combinations from a route. Every result is marked `candidate_only` and needs reading before it can be used as evidence.

## Limits

- One UTF-8 JSON profile of at most 16 KiB, with version `1` and the fields shown above. Unknown fields are rejected. The existing corpus reader also applies its regular-file, no-symlink and aggregate input limits.
- 1–16 groups and up to 128 terms across the profile. Each group needs at least one term. Exact duplicate terms within one group are rejected. Each term is at most 128 UTF-8 bytes and contains a letter or number.
- 1–8 routes, each with a nonempty `all` list and up to eight exclusion clauses. Every clause contains distinct IDs of defined groups. Group and route IDs are unique within their lists and use up to 48 ASCII lowercase letters, digits or underscores, beginning with a letter.
- Labels are required and limited to 128 UTF-8 bytes. Hints are required and limited to 256 UTF-8 bytes. Terms, labels and hints reject leading and trailing whitespace and control characters.
- `--limit` accepts 1–200 and defaults to 20 per route.
