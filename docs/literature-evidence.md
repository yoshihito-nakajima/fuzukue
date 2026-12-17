# Literature evidence and comparison API

Rust callers can use `fuzukue_cards::literature::evidence` for evidence recorded
from a source and for comparisons across sources. The module works with data
provided by the caller and performs no file or network I/O.

## Record what the source says

`Reading<T>` uses the v1 JSON representation. Only `observed` carries a
`value`. A default reading is `not_checked`.

| Status | Meaning | Comparison |
| --- | --- | --- |
| `observed` | A value was read from the source | Compare the raw values |
| `unreported` | The checked material did not report a value | Hold |
| `not_checked` | The material has not been checked | Hold |
| `not_applicable` | The field does not apply | Compare as a distinct state |

`Reading::missing` returns the reason for a missing value. Two
`not_applicable` readings match. An observed value and `not_applicable`
differ. A missing reading holds the comparison even when the other side is
missing in the same way.

A `Panel` has a search trail and `Reading<CitedText>` annotations. Each
observed annotation has a plain-text explanation and its own locator. For
example, a synthetic bridge study can record this panel.

```json
{
  "search": "Reviewed the load chart and discussion",
  "observation": {
    "status": "observed",
    "value": {"text": "Midspan deflection was 4 mm.", "locator": "Figure 2 A"}
  },
  "interpretation": {
    "status": "observed",
    "value": {"text": "The authors attribute the result to joint stiffness.", "locator": "Discussion §2"}
  },
  "units": {"status": "unreported"}
}
```

Call `Panel::validate` and `Location::validate` on decoded input. Use
`Panel::fields` and `AnnotationKind` to distinguish direct observations,
authors' interpretations, contextual annotations, and speaker notes. An
observed interpretation records what the authors said. It leaves the
underlying claim open. `Panel::display` emits verified notes and includes
speaker notes only with explicit reproduction permission. Callers supply
verification and rights from their own source records.

## Compare by field key

Build a `ComparisonRows` collection for each side. Each row has a stable key,
a display label, and a typed reading with text, an integer, or an ordered
integer list. Choose matching units and meanings for each key before comparing.
For example, record the applied load under `load` in both the bridge report and
the field notebook, even if the two labels differ. Row order can differ too.

`ComparisonRows::new` rejects blank or duplicate keys. `compare` pairs exact
keys in left-hand order, followed by fields that occur only on the right.
Unpaired rows hold the comparison. `RowMatch::relation` compares raw values
and states, so rounded labels and localized formatting cannot turn a
difference into a match. `Relation::between` also works directly with
`Reading<T>` when `T` supports equality.

Attach a `Citation` to a row when the source and locator for that field are
known. `RowMatch::write_values` renders the citation on its own side and
marks an absent row separately from an unchecked reading. A citation records
where to look. It supplies no missing measurement or verification. The API
emits plain text with the Literature display labels. Use `evidence::markdown`
when embedding that text in Markdown. Use `evidence::url` to validate explicit
HTTP(S) URLs before placing them in structured output.

## Inhibitor adapter

The [inhibitor case](inhibitor-case.md) uses these types for its v1 readings,
figure annotations, and condition comparisons. It supplies experiment
provenance with its source and experiment headings. Product and manufacturer
rules, treatment and timing, primary-paper selection, the single-comparison
boundary, DEG and prediction readiness, and report 01 and stages 00–07 all
belong to the adapter. The adapter owns input and study limits, permissions
for source passages, and the confirmation and no-clobber save workflow.

The `inhibitor_case` integration target exercises the public API with the
synthetic bridge records and verifies the inhibitor's generated study and
Markdown.
