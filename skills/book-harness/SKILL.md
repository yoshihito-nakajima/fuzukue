---
name: book-harness
description: Inspect Book routes, plan prerequisite-aware lessons, compare and split readers, check truth tables, extract cited cards, and import and verify LaTeX books in fuzukue.
---

# Book harness

Guide: `docs/book-harness.md` in the fuzukue repository. This skill follows the migration rules of the upstream `book-harness` skill (labo-skills, PR #18, merge revision `123eb23502ff597222cb3c31bd49e48e84e4c04c`, `skills/book-harness/references/migration.md`). fuzukue does not run that skill's tools. It has its own importer and its own card layout, so read the mapping section of the guide before carrying upstream commands over.

## What fuzukue does

- `import_latex_book {main, out_deck, verify?}` (CLI: `fuzukue-cards import-latex <main.tex> <out-deck> [--no-verify]`) expands the original's `\input`/`\include` files and writes a new deck. `out_deck` must not exist yet; the user approves the import before it starts.
- The deck holds `structure.yaml` (parts, chapters, sections, card order), `preamble.tex`, and one directory per card with `statement.tex`, `proof.tex` when there is a proof, and `card.md` (id, kind, title, source line ranges). Sibling `<deck>.import-report.md` records warnings and the PDF comparison.
- The importer takes everything it can parse, labelled or not. It does not take a label catalogue, a line range or an owner.
- `build-latex <deck>` (or the GUI) assembles `build/paper.pdf` from the cards.

## Structure, excerpts and teaching outlines

Use `secretaire research-harness book --root WORKSPACE` followed by one of these commands. Use the executable from `secretaire-path.txt` in an exported skill. The standalone prefix `fuzukue-cards --root WORKSPACE book` uses the same implementation.
Deck and output arguments are relative to the workspace.

- `structure BOOK` returns ordered course section keys and card IDs alongside the complete layout. Heading and proof entries stay in their original order in the layout.
- For a legacy pool, use `structure BOOK --route SLUG`, then `excerpt BOOK --route SLUG --section KEY` or `--card ID`. These read `route/SLUG/route.yaml`, `pool/` and the reachable routes' `card/` or `cards/` directories without conversion. `includes` lists route slugs in reading order. Each dependency appears once before its parent in `route_order`. Use the combined `sections` for selection and `layout` for the selected route’s original spellings. Card `aliases` lists resolve to a single ID. Ambiguous names and cyclic includes stop the export. Inspect `sources` and `proves` on individual cards. Use the listed proof card ID to read a separate proof. A catalogue entry alone does not verify the original.
- `excerpt BOOK --section KEY` or `excerpt BOOK --card ID` exports JSON with the selected card text, its file and line range, and the hash of the exported text. Read each manuscript range's status before citing it. A matching manuscript hash verifies the recorded original range. The current card may have been edited independently.
- `course-structure LECTURE` produces a `structure.yaml` draft from written and done sections, in the order recorded in `course.toml`. Keep the lecture deck separate from the book. Review the draft before applying it to an existing outline.
- `sync BOOK` emits the source drift and theorem coverage report. An outstanding finding or lack of tracked sources produces exit status 1.

Structure, excerpt and outline output goes to stdout by default. Use `--out FILE` to save to a fresh file in an existing workspace directory. Keep excerpts local when they contain private material. These commands require no Python, Pandoc or TeX subprocesses.

## Prepare a lesson or reread

Insert `--route SLUG` immediately after BOOK for existing pool routes. Keep these reports local. They grant no review credit.

1. Use `preflight BOOK --out before.json` to check placement, prerequisites, proof links and reading text. Resolve findings before splitting or comparing. Use `sync` independently for manuscript drift.
2. Use `plan-lesson BOOK --goal ID` before exporting full text. Repeat `--goal ID` or add related material with `--include ID`. Read `core` first. `order` lists all dependencies in prerequisite order. Review each omitted prerequisite in `boundary` with its referring cards. For old A/B cards, excerpts retain the named reading sections, omitting separate review and proof-technique headings.
3. To record a decision, add `--decisions FILE --out lesson.json`. Supply JSON such as `{"outcome":"Apply the rule","level":"standalone","bridges":{"def":{"mode":"teach","text":"State the definition","check":"Classify an example"}}}`. Give each boundary ID one bridge. Use `teach`, `given` or `assume`. Choose level `assumed` exactly when any bridge uses `assume`. Repeat the same command with `--verify lesson.json` in place of `--out lesson.json` before reuse. Reassess changed plans.
4. For a revised reader use `compare-readers BOOK --prior before.json` to focus on added, removed, moved or changed cards. Use `split-reader BOOK --out DIR` only when separate JSON excerpts are needed. Choose a fresh path and check for the final `manifest.json`, also accepted by `--prior`. These commands use Fuzukue decks and manifests. Legacy HTML bundles and review receipts need separate checks.
5. For explicit two-valued TeX arrays use `check-truth-tables BOOK --card ID --count N`. Only for a declared single valuation add `--witness 2=F` (table 2, final output F). Optional `--aliases FILE` maps table numbers to formula aliases, e.g. `{"2":{"A":"¬p"}}`. This checks truth values and coverage, and leaves proof validity to the reviewer.

## Rules

1. **Mirror first.** Treat the first import as a read-only mirror. The original manuscript stays the authoritative text. Do not edit cards while people still edit the original, or the two drift apart.
2. **Verify before relying on it.** Read `<deck>.import-report.md`: warnings, unresolved references, and the PDF text and AUX comparison. Run `reading_sync_check` on the deck; read `stale_cards`, `uncovered_theorems`, `untracked_cards` and `stale_files`. It changes nothing. Without `pdftotext` the text comparison is skipped; say so rather than reporting a match.
3. **Cut over only with the writers stopped.** Switch to editing cards when nobody edits the original and the checks are clean. Re-import is not a merge: it needs a new `out_deck`, and card edits made in the old deck are not carried over. Keep the original files (the upstream skill moves them to `retired/`; fuzukue has no command for it, so do it by hand and record it).
4. **Keep old names.** Card ids come from the original LaTeX labels where there are any. Do not rename them without checking the references.
5. **Report what is true.** Imported, verified, and cut over are different states. A report that is missing or a comparison that was skipped means "not verified".

## Differences from upstream

For a legacy outline, `save BOOK --route SLUG --out COPY.yaml` copies the unexpanded YAML byte for byte to a fresh file. Use `sync BOOK --route SLUG` for a read-only comparison of imported Body fingerprints against anchors and recorded manuscript hashes. Look at `findings` and `checked`. Do not refresh an anchor as a side effect.

Only with explicit approval, edit one imported `legacy: true` Markdown pool card by its canonical ID. Obtain the whole-file `revision` from a fresh excerpt before **each** operation.

- `set-owner BOOK --route SLUG --card ID --revision SHA256 --owner NEW_ROUTE` updates only `owner_route`. The destination must already list this card. A3 proof selection (`owner`) and borrowing records remain separate.
- `save BOOK --route SLUG --card ID --revision SHA256 --from FILE` replaces the imported Body section from a workspace-relative text file. Supply no headings, front matter or reviews. Keep inline comments for manual reconciliation. Reinspect and sync after the edit.

Choose a new output file for excerpts. The importer has no `--lines`, `--map` or `--owner`, A1-A6 classification, `labo book` command suite or `verify_import` coverage report. The guide lists the migration stages in fuzukue's terms.
