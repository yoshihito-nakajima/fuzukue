# Method sources

Select the original card from the route, including cards in `pool/`, `src/`, or `route/NAME/`. Use `card` with the exact heading or `question` with a `kind: ask` card ID to select its `問い` section. This lookup performs no run and follows no card links.

```sh
printf '%s\n' '{"type":"question","id":"compare"}' |
  fuzukue-server research-harness source-reference --root tests/fixtures/source-reference method method/route/demo/card/compare.md --excerpt
```

Use FILE relative to the authorized root. The command returns a reference with the exact file revision. Use `--excerpt` only for authorized content. For revalidation feed the returned `reference` object to the same command with `--recheck`. Handle missing, ambiguous, stale and restricted results before citing or copying a source.
