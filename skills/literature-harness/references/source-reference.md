# Literature sources

Take the exact local claim, source card, or record ledger from the current Literature selection. Use its canonical ID. A card excerpt needs an exact level-two heading. A record excerpt selects the scalar `finding` or `text` field. Review [the main guide](../SKILL.md) for evidence classification and source screening.

```sh
printf '%s\n' '{"type":"evidence","id":"east-reading","field":"finding"}' |
  fuzukue-server research-harness source-reference --root tests/fixtures/source-reference literature literature/pool/records/harbor.yaml --excerpt
```

Use FILE relative to the authorized root. The command returns a reference with the exact file revision. Use `--excerpt` only for authorized content. For revalidation feed the returned `reference` object to the same command with `--recheck`. Handle missing, ambiguous, stale and restricted results before citing or copying a source.
