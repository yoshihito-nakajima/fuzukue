# Book sources

Choose the original Markdown card identified by the Book outline or excerpt. Use the canonical ID or an alias in that card's front matter. `Body` also finds imported `本文` and `Body (imported text)`. Multiple matching headings are ambiguous. Bind any separate TeX file explicitly and use a `text` byte span.

```sh
printf '%s\n' '{"type":"card","id":"def:datum","section":"Body"}' |
  fuzukue-server research-harness source-reference --root tests/fixtures/source-reference book book/pool/datum.md --excerpt
```

Use FILE relative to the authorized root. The command returns a reference with the exact file revision. Use `--excerpt` only for authorized content. For revalidation feed the returned `reference` object to the same command with `--recheck`. Handle missing, ambiguous, stale and restricted results before citing or copying a source.
