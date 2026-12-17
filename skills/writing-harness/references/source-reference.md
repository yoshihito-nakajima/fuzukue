# Writing sources

Select the original draft card. Use its card ID or its native TeX label. The returned locator uses the canonical card ID. Supply an exact heading such as `Statement` or `Proof`. The revision covers the entire card, including its front matter.

```sh
printf '%s\n' '{"type":"card","id":"def:settled","section":"Statement"}' |
  fuzukue-server research-harness source-reference --root tests/fixtures/writing-harness writing cards/def/def-settled.md --excerpt
```

Use FILE relative to the authorized root. The command returns a reference with the exact file revision. Use `--excerpt` only for authorized content. For revalidation feed the returned `reference` object to the same command with `--recheck`. Handle missing, ambiguous, stale and restricted results before citing or copying a source.
