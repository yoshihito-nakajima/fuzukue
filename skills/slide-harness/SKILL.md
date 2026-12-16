---
name: slide-harness
description: Check slide sources, generate a private offline HTML preview, export ordered Beamer source and map fragile frames to SyncTeX lines and PDF pages with the Rust fuzukue-cards CLI.
---

# Slide harness

Use `secretaire research-harness slide --root WORKSPACE` followed by the operations below. Use the executable recorded in `secretaire-path.txt` in an exported skill. The standalone prefix `fuzukue-cards --root WORKSPACE slide` runs the same commands. Paths are workspace-relative. Keep the original cards, TeX fragments and review comments in place.

1. Read `structure.yaml` and run `check DECK`. Resolve invalid references first. Inspect changed statements, proofs and cited ranges before renewing any anchor.
2. Run `anchor DECK ID...` for reviewed inputs. Use `tex:fragment.tex` for a fragment. Use `--all` only after reviewing the whole deck. Keep `slide-anchors.json` with the deck. Run `check DECK` again.
3. Run `export DECK --out OUTPUT.tex` to a fresh path in an existing directory. Inspect the exported source. A card uses `slide.tex`, then `statement.tex`, then its body verbatim. Supply a TeX fragment if the Markdown needs adaptation.
4. Run `map DECK --tex OUTPUT.tex` for ordered JSON. Each entry gives the title, IDs, opening line and `synctex_line`. Use the closing line in `synctex_line` for forward search. The opening line can land on the previous page.
5. For a PDF already compiled from this exact export with SyncTeX enabled, add `--pdf OUTPUT.pdf` to `map`. Check the returned one-based pages against the PDF. Keep the matching sidecar beside the PDF. Report skipped or failed lookups explicitly.

Sections accept `frames` or legacy `items`. Use a card ID, `{frame: Title, cards: [id, ...]}`, or `{frame: Title, tex: fragment.tex}`. A frame can combine cards and a fragment. External IDs use `namespace:id`. Repeated frames share input anchors and have separate map entries.

These commands need no Python. Only the PDF lookup runs `synctex`. PDF compilation and audit remain separate. The map applies to the CLI export. Keep legacy script comments in their original files and do not claim that a historical PDF matches a newly generated export.

## Check an existing Markdown PLAN

Pass the workspace-relative configuration file itself in place of DECK for the older format.

- `check TALK/slide-harness.toml` reads numbered frames, stable Slide IDs, symbol declarations and either a Structural reason or Evidence references. File references use the original locator, path spelling and SHA-256. Pass `--pdf TALK/talk.pdf` to verify the labelled Beamer frame order including overlays with `pdfinfo -dests`.
- `anchor TALK/slide-harness.toml ID...` updates only reviewed frames. `--all` also drops removed frames unless they contain extra review data.
- Add `--html` to both `check` and `anchor` to compare or deliberately refresh the static fragment, image, style and earlier target versions. Without that option, HTML versions are left untouched. Recheck downstream slides after changing a referenced target. Never overwrite or discard the original `reviews/html-comments/` folder.
- Run `preview TALK/slide-harness.toml --out TALK/review.html` after a successful HTML check. Choose a fresh filename outside the fragment directory. The private snapshot includes text, basic formatting, embedded declared images, source locators and local links back to reviewed `data-from` targets. It omits project styles, authored hyperlinks, scripts, PLAN speaker notes and separate review comments.
- For equations, put plain TeX inside `<span data-target="distance" data-math>...</span>` or use a `div` for a display equation. Keep markup outside the equation. Use `&lt;` and `&amp;` for comparison and alignment characters. Preview converts common fractions, roots, scripts, Greek symbols, operators and aligned or gathered rows to static MathML. The tooltip preserves TeX. Amber text marks unsupported or malformed source. Review those expressions in the original presentation and verify final typography in the PDF. The preview never runs TeX, loads MathJax, starts a server or updates review comments.
- For a **private** review copy only, append `--with-comments` to the preview command. This reads `reviews/html-comments/*.json` and includes open and resolved comments with their quotes, figure coordinates, target links and frame revision status. Deleted comments are excluded. A matching frame hash says nothing about the browser-generated DOM signature. Revisit the original before acting on a stale or missing target. Generate a separate clean copy before distribution.
- For Book evidence, set `kind = "book"`, `path` and `route` on the source. Inspect the selected proof, premises and borrowed versions. Resolve stale borrow declarations in the owning project before anchoring.
- For Method, review step line ranges, the latest successful run record and its tracked files, and any pinned `book_basis` against the configured Book under `WORKSPACE/local`. Use `alias:passage--claim--id` for a mapped reading claim. Run Method checks for formula and reader validation. The slide checker reads records without executing commands.
- Literature references can follow local records, searches and claims. For external dependencies, bind each namespace to a local source alias in the slide TOML. For example, `[sources.survey.evidence]` with `article = "paper"` resolves `article:lemma` through the configured Writing source `paper`. Method aliases work the same way. Never invoke arbitrary commands from imported manifests or replace a missing source with an unrelated hash.
- Use a deck directory for the separate TeX export and SyncTeX map. A successful PLAN check cannot establish that an older PDF matches a new export.
