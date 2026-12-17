# Slide and Study sources

Select the original editable `.slides.json` or fenced `.study.md`. In a deck, a question ID selects the slide with that ID and its `question` item. An evidence locator can check the section attached to a particular slide and item. Use a separate `study` binding for a standalone Study. Original, quote and translation excerpts follow the Study's existing rights rule. The lookup supplies neither image data nor speaker notes.

```sh
printf '%s\n' '{"type":"evidence","id":"chart","on":{"slide":"observations","item":"difference"}}' |
  fuzukue-server research-harness source-reference --root tests/fixtures/study-reader slide evidence.slides.json
```

Use FILE relative to the authorized root. The command returns a reference with the exact file revision. Use `--excerpt` only for authorized content. For revalidation feed the returned `reference` object to the same command with `--recheck`. Handle missing, ambiguous, stale and restricted results before citing or copying a source.
