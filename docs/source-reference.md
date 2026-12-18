# Scoped research source references

A v1 source reference identifies one location in one revision of a document or logical artifact. Literature, Method, Writing, Book and Slide use the same read-only lookup. The caller supplies authorization for an exact file on each lookup. The protocol crate can construct and carry a reference on either server or desktop.

## Rust interface

Use `fuzukue_server_protocol::source_reference::{SourceReference, SourceKind, SourceLocator, SourceRevision, PdfRegion, SlideItem, EvidenceField}`. The server's Unix implementation is `fuzukue_server::source_reference`.

```rust
use std::path::Path;
use fuzukue_server::source_reference::{LookupFailure, SourceBinding, SourceScope};
use fuzukue_server_protocol::source_reference::{SourceKind, SourceLocator, SourceReference};

fn select(authorized_root: &Path) -> Result<SourceReference, LookupFailure> {
    let scope = SourceScope::open(authorized_root, "harbor-study")?;
    let binding = SourceBinding {
        id: "definition-datum",
        kind: SourceKind::Book,
        relative_path: Path::new("book/pool/datum.md"),
        allow_excerpt: false,
    };
    let locator = SourceLocator::Card {
        id: "def:datum".into(),
        section: Some("Body".into()),
    };
    scope.resolve(&binding, &locator, false)
}
```

- `SourceReference::new(scope: String, source: String, kind: SourceKind, revision: SourceRevision, locator: SourceLocator, excerpt: Option<String>) -> Result<SourceReference, &'static str>` validates shape. Call `SourceRevision::from_bytes(&[u8])` on the exact bytes or `SourceRevision::try_from(String)` on a saved digest. The reference exposes `scope()`, `source()`, `kind()`, `revision()`, `locator()` and `excerpt()`.
- `SourceScope::open(root: &Path, id: &str) -> Result<SourceScope, LookupFailure>` opens the host-authorized root. `scope.resolve(&binding, &locator, excerpt)` and `scope.recheck(&binding, &reference, excerpt)` return `Result<SourceReference, LookupFailure>`. `excerpt` requests text and `binding.allow_excerpt` sets the current permission ceiling. Supply the binding from trusted project state or an authorized user selection.
- For phase 2, record the selection against the same bytes shown in the viewer. Use the host's stable project and document or artifact keys for `scope` and `source`. Convert UI coordinates to the conventions below, then construct a reference. Treat its excerpt as untrusted cached text and render any authorized output as plain text.
- For phase 5, persist the reference, preferably without an excerpt for dependency tracking. Rebuild the binding from the current authorization context, then call `recheck` with `excerpt = false`. It checks identity and digest before resolving the existing coordinate. A changed revision is stale even when the selected lines are identical. Retain the original reference until a human reviews and chooses a new revision. Existing harness fingerprints and review bases keep their own meanings.

## V1 wire contract

`version` is the integer `1`. `scope` and `source` form the stable host-bound identity. Keys and locator IDs are 1–256 UTF-8 bytes of letters, numbers, periods, underscores, hyphens or colons. `revision` is the lowercase, 64-character SHA-256 digest of the exact file bytes, including line endings. `kind` is `pdf`, `text`, `literature`, `method`, `writing`, `book`, `slide` or `study`. `locator` is a tagged object. Omit optional fields when unused. `excerpt`, when present, is at most 1,024 UTF-8 bytes. Unsupported versions and unknown fields are rejected. Bound serialized inputs to `MAX_SOURCE_REFERENCE_JSON_BYTES` (16 KiB) before deserialization.

| Locator `type` | Fields and meaning |
|---|---|
| `pdf_page` | `page` is a one-based actual PDF page. Optional `region` has `left`, `top`, `right` and `bottom` as fractions of the displayed page from the upper left. Edges must form a nonempty rectangle inside the page. Optional `figure` is a supplied figure label, up to 256 bytes. The lookup checks page existence and coordinate bounds. Figure labels are annotations, and the PDF adapter returns coordinates only. |
| `utf8_span` | `start` and `end` are zero-based UTF-8 byte offsets with an exclusive end. The span must be nonempty, lie within the original text, and end and start at character boundaries. |
| `card` | `id` is a native card ID or a supported alias. Optional `section` names a level-two heading, up to 256 bytes. The resolver returns the canonical ID and actual heading. An excerpt requires a heading. |
| `section` | `id` is a standalone Study v1 section ID. An approved excerpt selects its lecture. |
| `question` | `id` is a Method `ask` card ID or native slide ID. Selects the Method card's `問い` section or the slide's `question` item. |
| `slide` | `id` is a native slide ID. Optional `item` selects an exact item ID. Excerpts are available for text, note and math items. |
| `evidence` | `id` is a Literature record or Study section ID. Optional `field` is `text` or `finding` for a Literature record, and `quote`, `original` or `translation` for Study. An excerpt requires a field. In a deck, optional `on: {"slide":"ID","item":"ID"}` checks the existing binding, including the reader's legacy section fallback. |

Successful CLI output is `{"status":"resolved","reference":{...}}`. The other outcomes contain only `status`.

| Status | Meaning |
|---|---|
| `missing` | The selected file, location, binding, field or requested text was absent. An out-of-bounds UTF-8 span also produces this state. |
| `ambiguous` | Multiple matching records, aliases or card section headings in the selected file. |
| `stale` | The file changed during the read or its digest differs from the saved reference. |
| `restricted` | The input, path, file, format, scope, identity, or requested disclosure failed validation or permission checks. |

See [native selection and chat turns](selection-context.md) for the frozen projection, access boundary and proposal binding.

## Research harness CLI

Run from the source checkout for these synthetic examples. Omit `--root` to use the current project directory. `FILE` is relative to that root. The CLI uses one JSON locator on stdin. All lookup states return JSON on stdout, so callers must check `status`. Invocation errors such as unknown flags use the CLI's error exit.

```sh
rh() { fuzukue-server research-harness "$@"; }

printf '%s\n' '{"type":"card","id":"tide","section":"Observation"}' |
  rh source-reference literature tests/fixtures/source-reference/literature/pool/claims/tide.md --excerpt

printf '%s\n' '{"type":"question","id":"compare"}' |
  rh source-reference method tests/fixtures/source-reference/method/route/demo/card/compare.md --excerpt

printf '%s\n' '{"type":"card","id":"def:settled","section":"Statement"}' |
  rh source-reference writing tests/fixtures/writing-harness/cards/def/def-settled.md --excerpt

printf '%s\n' '{"type":"card","id":"def:datum","section":"Body"}' |
  rh source-reference book tests/fixtures/source-reference/book/pool/datum.md --excerpt

printf '%s\n' '{"type":"evidence","id":"chart","on":{"slide":"observations","item":"difference"}}' |
  rh source-reference slide tests/fixtures/study-reader/evidence.slides.json

printf '%s\n' '{"type":"evidence","id":"noon","field":"quote"}' |
  rh source-reference study tests/fixtures/study-reader/garden-pdf.study.md --excerpt

printf '%s\n' '{"type":"pdf_page","page":1}' |
  rh source-reference pdf tests/fixtures/study-reader/source.pdf
```

Pass the returned `reference` object alone on stdin with `--recheck` and the same trusted kind, root, file and IDs. `--scope ID` and `--id ID` let a caller keep project and artifact identity stable across path changes. The default scope and artifact keys are respectively SHA-256 of the absolute root spelling and the root-relative path. The paths themselves are omitted in results.

Use `rh guide FAMILY references/source-reference.md` for packaged family-specific help. For a launcher exported with `--launcher`, invoke the launcher directly in place of `fuzukue-server research-harness`.

Use `rh guide slide references/source-impact.md` for forward and reverse traversal, observation capture and scoped recheck. The impact command uses the same exact file grants and v1 references. Its results describe the bindings and links available for a single operation.

## Read boundary

The lookup opens one explicitly bound regular file under a directory descriptor. It rejects absolute file paths, empty or hidden components, dot segments, sensitive names, symlinks, hard links and mount crossings. Parsers use bounded in-memory input. Maximum file sizes are 1 MiB for Markdown cards and Study, 4 MiB for Literature ledgers and UTF-8 documents, 32 MiB for native decks and 50 MiB for PDFs. Text bindings accept `.txt`, `.md`, `.tex`, `.rs` and `.lean`, with Study routed through its typed adapter. Card front matter is parsed using the respective harness rules.

The command does no filesystem discovery and follows no paths, URLs, commands or related documents in source material. To read a separate Book proof, PDF, or textual file, provide its own authorized binding. Slide uses editable v1 decks and embedded Study data. Older Slide PLAN and TeX workflows can select authorized text or PDF coordinates through the shared adapters. Figures, embedded images, speaker notes, whole cards and source metadata remain in their originals. A Literature record binding can permit selected authored `text` or `finding`; Study also requires the native excerpt-rights policy. Excerpt approval is for the selected plain text, including any literal content written by its author.

## Versioned selection interchange

Use `fuzukue_server_protocol::source_reference::versioned` for the selection format with `scope`, `source`, `sha256` and `location`. Existing conversation pins and source-impact records use the scoped research format above. A resolver must authorize the saved artifact and resolve the opaque identity before applying a selection.

[`SourceReference`](../crates/fuzukue-server-protocol/src/source_reference/versioned.rs)
pins one explicit selection to one saved edition. Moving the viewer leaves the
selection unchanged. **A reference never grants access.** The
[research desk](research-desk.md) can store thread-scoped references as
question metadata. An explicit chat handoff does not transmit them.

### Wire format

The following example selects the first two bytes of a file containing exactly
`abc` with no final newline.

```json
{
  "version": 1,
  "scope": "project_A",
  "source": "doc-2",
  "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
  "location": { "kind": "utf8_span", "bytes": [0, 2] }
}
```

Use `SourceReference::decode(&frame)` on untrusted JSON. It checks the **16 KiB**
limit (16,384 bytes including whitespace) before parsing a single value.
Bound the incoming frame while reading it, too. Direct Serde deserialization
checks structure and values but cannot enforce the original byte count.
Only version 1 and the fields defined here are accepted. The reference contains
no excerpt, image, path, URL, or grant.

- The owning resolver assigns the case-sensitive pair `(scope, source)`.
  A scope identifies a namespace, and a source identifies one artifact within
  it. All IDs, including section, slide and item IDs, are opaque tokens of
  1–128 ASCII letters, digits, underscores or hyphens. Use a mapping for local
  names outside this alphabet. Never derive a filesystem location from a token.
- `SourceReference::new` hashes the complete saved byte sequence. `sha256` is
  64 lowercase hexadecimal digits. Include the BOM, line endings and all other
  bytes unchanged. For a study file or slide deck, hash the saved study file or
  deck itself. A linked PDF's digest alone cannot identify that edition.

Each `location` has one `kind` and exactly the associated fields.

| `kind` | Fields | Meaning |
| --- | --- | --- |
| `pdf_page` | `page` | Whole page. Pages start at 1 and fit in a `u32`. |
| `pdf_region` | `page`, `bounds` | One-based page and four normalized edges as defined below. |
| `utf8_span` | `bytes` | Two `u32` offsets `[start, end]` with `start < end`. Count bytes from zero and exclude the end. |
| `study_section` | `section` | Stable section ID within this study edition. |
| `slide` | `slide` | Stable slide ID within the saved deck. |
| `slide_item` | `slide`, `item` | Stable item ID within the named slide. |

### PDF coordinates

Use the effective **CropBox after the page's intrinsic clockwise `/Rotate`**.
The upper left is `(0, 0)`. X increases to the right and Y downwards, each
divided by the corresponding rotated dimension. `bounds` stores
`[left, top, right, bottom]` as finite `PageFraction` values in `[0, 1]`.
Require `left < right` and `top < bottom`. Remove viewer zoom, pan, layout
offsets, display scaling and temporary rotation before capture. Apply the
current view transforms only when displaying the selection.

`PdfRegion::from_pdf_rect` takes the CropBox and selection in unrotated PDF
user space, both ordered `[x_min, y_min, x_max, y_max]` with Y increasing
upwards. For CropBox `[20, -10, 420, 190]`, selection `[70, 40, 220, 190]`
gives `[0.125, 0, 0.5, 0.75]` at 0° and `[0.25, 0.125, 1, 0.5]` at 90°.
If the renderer already supplies intrinsically rotated coordinates, use the
normalized edges directly. Convert page numbers explicitly when adapting to zero-based
[SyncTeX navigation](writing-navigation-citations.md). Local
[reading areas](files-reading.md) store width and height in the last two slots.

### Caller responsibilities

1. Freeze the location and edition when the user selects them. At each use,
   including a send or retry, resolve both IDs together against trusted bindings
   for the current caller. Obtain a fresh read grant for that exact artifact
   and operation before accessing it, including cached content. Separately
   authorize disclosure to the recipient or model. Even IDs and hashes can
   reveal associations.
2. Check that the artifact type matches the location. Call `matches_revision`
   on a fresh authorized snapshot, then resolve the location on those
   **same bytes**. Check that the page exists, each ID resolves uniquely and
   an item belongs to the selected slide. If resolution also needs a linked
   original, independently verify its grant and exact edition.
   Never substitute a title, current page, ordinal, or similarly named file.
   If stable IDs are unavailable, that selection is unsupported.
3. For text, `utf8_selection` verifies the whole digest, UTF-8, bounds and both
   character boundaries before returning a borrowed slice. Construction checks
   the span against the supplied bytes too. Deserialization alone cannot
   establish any facts about a separate file.
4. On a changed edition, revoked grant, missing or ambiguous location, or
   unsupported peer, stop and preserve the draft. Indicate what needs renewed
   access or reselection. Never silently drop, retarget or widen a selection.
   An unavailable comparison leaves freshness unknown. A future one-shot
   handoff should use only the authorized selection for that send and require
   a new explicit selection for another question.

### Design credit

Yoshihito Nakajima ([@yoshihito-nakajima](https://github.com/yoshihito-nakajima))
proposed pinning selections in [issue #37](https://github.com/momota1029/fuzukue/issues/37)
and [PR #38](https://github.com/momota1029/fuzukue/pull/38)
([1762431d](https://github.com/momota1029/fuzukue/commit/1762431d38306858fc750ac694e2bcc31859ee7e)).
This independent Rust adaptation uses one location tag, a bounded decoder
and a content-free v1 wire format. See the
[protocol tests](../crates/fuzukue-server-protocol/tests/source_reference.rs)
for complete examples.
