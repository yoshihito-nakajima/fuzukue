# Slide harness

Work on a copy of the sample workspace with the [Slide skill](../skills/slide-harness/SKILL.md). The initial check reports unanchored inputs. Review them before the anchor step. The export destination must be unused and its parent directory must exist.

```sh
fuzukue-cards --root examples/lab slide check slides/levy-talk
fuzukue-cards --root examples/lab slide anchor slides/levy-talk --all
fuzukue-cards --root examples/lab slide check slides/levy-talk
fuzukue-cards --root examples/lab slide export slides/levy-talk --out talk.tex
fuzukue-cards --root examples/lab slide map slides/levy-talk --tex talk.tex
```

The commands above require only the Rust binary. To refresh selected inputs, replace `--all` with IDs such as `lf:def-mm-space tex:motivation.tex`. The CLI reads local and namespaced cards through `Graph::load_deck` and checks manuscript ranges through `reading_sync`. It preserves extra top-level fields in the anchor JSON, including review notes. Changes to a tracked manuscript hash need reconciliation at the source before anchoring. An anchor covers one input. Layout and title changes require review and a fresh export.

## Locate fragile frames

Beamer collects a fragile frame and reads its content back when it reaches `\end{frame}`. The opening line can resolve to the preceding page. The exporter records line positions while emitting each frame, including multi-line content, provenance comments and fragments. `map` checks current revisions and compares the TeX bytes with a fresh in-memory rendering before returning the map. It never edits the export.

Each JSON entry includes `ids` in source order, `title`, `first_line` for source inspection and `synctex_line` for forward lookup. The title page has no entry. A group shares one lookup and repeated cards get a separate position on each occurrence. All lines and PDF pages are one-based.

With a matching compiled PDF and SyncTeX sidecar, run the following command.

```sh
fuzukue-cards --root examples/lab slide map slides/levy-talk --tex talk.tex --pdf talk.pdf
```

This calls `synctex view` on each closing line and returns sorted, distinct `pages` from the hits. A missing tool, failed query, empty result or invalid page fails the command. Without `--pdf`, pages are omitted. Never infer a page from frame order because overlays can change the page count. A lookup cannot establish that the PDF and sidecar are current. Retain the original review files when regenerating a deck.

## Compatibility and limits

The CLI accepts the existing renderer's `sections[].frames` and older `items` spelling. Title precedence is `[slides].title`, outline title, then deck title. `DeckConfig` accepts the usual `deck.toml`, `cards.toml` and `harness.toml` manifests with `kind = "slides"`. It uses the configured theme, aspect ratio and macro tables.

The CLI inlines source fragments. Markdown bodies are included verbatim. The separate manuscript builder uses TeX inputs and theorem wrappers, so its generated files have different line positions. PDF compilation, PDF audit, reverse search and editor navigation stay with that workflow. There is no converter for arbitrary historical slide scripts or their comment stores in this snapshot.
