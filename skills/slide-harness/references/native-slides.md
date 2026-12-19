# Author an editable presentation and its companion lesson

Use this guide when the user asks for a short deck and a detailed lesson that answers the same questions. Keep two editable UTF-8 v1 `.slides.json` masters and the source `.study.md` together in the authorized workspace. Use synthetic material in shared examples and tests. The commands here use the existing `reading-companion` executable. Check it is available with `reading-companion slides --help`. Use paths in existing directories and fresh output filenames.

## Compose several layouts from one source

Use this workflow when the layout may change. Keep four separate inputs under the authorized root. The content JSON owns stable slide and field IDs, notes, figure identities, panel crops, annotations and evidence locators. A fenced Study v1 owns the source passages, translations, commentary and rights. A view JSON chooses the ordered slide IDs for a presentation, lesson or appendix. A layout JSON maps roles to geometry and style. Keep subject-specific labels and the sequence of questions in the content. Never fetch source URLs or substitute a real experiment for a placeholder.

Try the fictional template from a repository checkout with the updated CLI on PATH.

```sh
examples=crates/fuzukue-reading/examples
h="$examples/harness"
out=$(mktemp -d ./harness.XXXXXX)
for layout in figure-left stacked; do
  reading-companion slides compose "$h/atlas.json" --study "$h/atlas.study.md" \
    --view "$h/presentation.json" --layout "$h/$layout.json" \
    --images "$examples/beamer-columns" --out "$out/$layout.slides.json"
  reading-companion slides check "$h/atlas.json" --study "$h/atlas.study.md" \
    --view "$h/presentation.json" --layout "$h/$layout.json" \
    --images "$examples/beamer-columns" --base "$out/$layout.slides.json"
  for ext in pdf pptx; do
    reading-companion slides export "$out/$layout.slides.json" --out "$out/$layout.$ext"
  done
done
```

- Replace `presentation.json` with `study.json` or `appendix.json` and choose fresh output names. Keep the same IDs. To add a layout, copy a layout v1, give it a new ID and change `slots.ROLE.rect` (top-left x, y, width, height in 960 × 540 points), `style`, `background` and `annotations`. Pass that path to `--layout` without changing the manuscript. Use `check` without a base for a dry run. Resolve missing roles, overflow and collisions at the reported IDs.
- Leave an unknown field blank with `state: unknown`. Record observations as `observed`, predictions or interpretations as `inferred`. Both need `refs` with a Study section and, when applicable, figure and panel IDs. Use separate fields with `read` set to `original`, `translation` or `commentary` for approved Study text. Never copy restricted excerpts into authored text. Keep private Study notes out of presenter notes.
- Review source rights and image-specific permission before adding a figure. Verify `study_sha256` and each figure's `sha256` against reviewed bytes. Stop on a stale pin and recheck affected claims and permissions. Never refresh hashes automatically. Use one full image, named panels with left/top/right/bottom crop fractions and marks with normalized x/y/width/height in the **original** image. Select marks explicitly for each visual. Review the actual exported crop and placement.
- Keep the generated baseline unchanged. For a refresh, add `--base ORIGINAL.slides.json --edited WORKING.slides.json` to the new compose command and use a fresh destination. Also generate the pristine new baseline without those flags for future refreshes. Reconcile structural edits and conflicting changes in the sources. PPTX edits do not round-trip. Inspect PDF pages and PowerPoint objects, notes, media and attributions before sharing. The Japanese walkthrough in `docs/slide-harness-layouts.md` includes a third layout and an edit example.

## Plan the pair

1. List the requested items in order and assign stable IDs such as `q01` and `q02`. Record the question, short answer, evidence section IDs, limits and the next check. For each open question name the exact missing source or comparison and what it would establish.
2. Write one concise, editable answer per item in the presentation. Cite the source beside the answer and print the corresponding lesson ID or page. Use the same question order in the lesson, with one independently understandable question per page. If a question needs more room, keep its continuation pages together, repeat the relevant question and source, and point the short answer to the first page. Use the shared IDs in the headings or a local index. The `link` field accepts HTTP(S) source links. Refer to local companion pages by file name and slide ID or page number.
3. Give each lesson page a question heading, the figure or precise source location on the left, definitions and interpretation on the right, and an answer with its limits and next check along the bottom. Explain the units, groups and what the reader sees. Distinguish observations, the source author's interpretation and the hypothesis for the new setting. Include the source title and a page, panel, table row or paragraph on the visible page. Use separate `text`, `note` and `image` items so the reader can edit text and move the figure independently.

## Author and attach the evidence

- Keep the evidence in a Study v1 `.study.md` with a `fuzukue-study` fence. Use stable section IDs, source locators, and a glossary. Use exact extracts only where expressly authorized, and pair each paragraph with a faithful translation that preserves numbers, qualifiers and uncertainty. Keep summaries and translator's notes separate. For restricted or unchecked material, keep the locator and status and omit the extract, translation and figure.
- Write the layout directly as JSON, or start with `reading-companion slides import INPUT.study.md --out DRAFT.slides.json`. Plain import converts all sections, may split long lectures and retains source locators. It leaves figures as descriptions or locators and the glossary in the study. Rearrange or reauthor the resulting items for the two layouts and review the imported notes and excerpt warnings. To seed one source page at a time use `reading-companion slides import INPUT.study.md --evidence SPEC.json --out PAGE.slides.json`, with a spec such as `{"version":1,"section":"am","purpose":"Compare readings","observation":"East is higher at 09:00."}`. The section ID must match the study. You can set `explanation`, `annotation` and `hypothesis` explicitly. For one permitted visible figure add `"image":{"file":"chart.png","permitted":true,"rights":"Original synthetic chart"}` and pass `--images FIGURES`. Use authorized PNG or JPEG files relative to that directory, with permission for both the source section and the figure. Omit both arguments for a locator-only page. Assemble the decks in the desired order yourself.
- Run `reading-companion slides enrich DRAFT.slides.json --study INPUT.study.md --map MAP.json --out READ.slides.json` for each deck. The map's `items` point from existing slide/item ID pairs to ordered lists of study section IDs. An optional `include` lists supplementary section IDs outside those lists. Enrich writes the selected sections and glossary as the top-level `evidence_study` object, and adds `evidence_sections` to each mapped item. Add `"figures":[{"section":"am","file":"chart.png","permitted":true,"rights":"Original synthetic chart"}]` to the map and pass `--images FIGURES` to attach an authorized reference image as `evidence_figures`. Each key in `evidence_figures` is a selected section ID with a value containing a PNG/JPEG data URI as `src`, `rights` and `permitted`. Both commands apply the study's existing excerpt-permission rules. The synthetic example uses the recognized `source.rights` text `架空の教材。転載・改変可。`.
- Enrich leaves the page layout alone. Put essential definitions and citations in editable items so they also appear in exports. To display an authorized reference figure, place a regular `image` item with the approved data URI as `src` in the left column, preserve its aspect ratio, and add a visible locator and credit. Keep the underlying evidence reference on the relevant item. With no authorized image, put the exact locator and a figure-unavailable note in that space. Retain the original draft and updated map if the evidence selection changes. Enrich requires a deck without embedded evidence.
- Edit existing item text or geometry with a v1 patch and a new output path. For adding/removing pages or items, changing IDs, or rewiring evidence, edit a copy of the JSON or revise the draft and enrich again. When copying items between decks, carry over the referenced sections and permissions or remap them to the destination study. Keep each section list nonempty and free of duplicates. Run `validate` on both masters after every edit and check that each citation still supports the edited statement. The validator checks structure, embedded references and permissions. Source accuracy and cross-deck correspondence require review.

## Try a two-question pair with invented measurements

Create the following files in an empty local working directory. All citations refer to the invented log described here. This example uses locators without images.

Save as `harbor.study.md`.

````markdown
```fuzukue-study
{
  "version": 1, "id": "harbor", "title": "Fictional harbor exercise",
  "terms": [{"term":"datum","aliases":["reference level"],"definition":"The zero from which height is measured."}],
  "sections": [
    {"id":"am","chapter":"Morning","title":"East and West at 09:00",
     "source":{"title":"Fictional Harbor Log","location":"Table A, 09:00 row","page":1,
       "rights":"架空の教材。転載・改変可。",
       "original":"At 09:00, East read 12 cm and West read 8 cm. Both readings use the same datum."},
     "translation":"9時に東地点では12 cm、西地点では8 cmを記録した。両方の測定値は同じ基準面を用いている。",
     "lecture":"East was 4 cm higher at 09:00."},
    {"id":"pm","chapter":"Afternoon","title":"East and West at 15:00",
     "source":{"title":"Fictional Harbor Log","location":"Table A, 15:00 row","page":1,"rights":"架空の教材。転載・改変可。"},
     "lecture":"East read 10 cm. The West entry is blank."}
  ]
}
```
````

Save as `brief-draft.slides.json`. The visible question IDs point to the corresponding lesson pages.

```json
{
  "version":1,"title":"Harbor briefing",
  "slides":[
    {"id":"q01","title":"Morning difference","items":[
      {"id":"question","kind":"text","x":48,"y":50,"w":864,"h":64,"font_size":32,"text":"Q01  Which site was higher at 09:00?"},
      {"id":"answer","kind":"text","x":48,"y":160,"w":864,"h":176,"font_size":32,"text":"East was 4 cm higher at 09:00."},
      {"id":"reference","kind":"text","x":48,"y":434,"w":864,"h":66,"text":"Fictional Harbor Log, Table A, p. 1, 09:00 row\nSee harbor-lesson.slides.json, Q01."}
    ]},
    {"id":"q02","title":"Afternoon difference","items":[
      {"id":"question","kind":"text","x":48,"y":50,"w":864,"h":88,"font_size":32,"text":"Q02  Was East still higher at 15:00?"},
      {"id":"answer","kind":"text","x":48,"y":160,"w":864,"h":190,"font_size":30,"text":"Open. The West reading is missing. Check the 15:00 West field sheet for a reading on the same datum."},
      {"id":"reference","kind":"text","x":48,"y":434,"w":864,"h":66,"text":"Fictional Harbor Log, Table A, p. 1, 15:00 row\nSee harbor-lesson.slides.json, Q02."}
    ]}
  ]
}
```

Save as `lesson-draft.slides.json`. Coordinates use a 960 × 540 point canvas with the origin at the upper left.

```json
{
  "version":1,"title":"Harbor lesson",
  "slides":[
    {"id":"q01","title":"Morning difference","items":[
      {"id":"question","kind":"text","x":48,"y":36,"w":864,"h":72,"font_size":32,"text":"Q01  Which site was higher at 09:00?"},
      {"id":"source","kind":"text","x":48,"y":132,"w":348,"h":246,"text":"Fictional Harbor Log, p. 1\nTable A, 09:00 row\nEast 12 cm, West 8 cm\nFigure unavailable. Use the table row."},
      {"id":"reading","kind":"text","x":426,"y":132,"w":486,"h":246,"text":"A datum is the zero used to measure height. Both readings share a datum and time. Subtract West from East to find the morning difference."},
      {"id":"answer","kind":"text","x":48,"y":404,"w":864,"h":108,"text":"East was 4 cm higher at 09:00. The difference describes one time point. Compare the 15:00 row for persistence."}
    ]},
    {"id":"q02","title":"Afternoon difference","items":[
      {"id":"question","kind":"text","x":48,"y":36,"w":864,"h":72,"font_size":32,"text":"Q02  Was East still higher at 15:00?"},
      {"id":"source","kind":"text","x":48,"y":132,"w":348,"h":246,"text":"Fictional Harbor Log, p. 1\nTable A, 15:00 row\nEast 10 cm, West blank\nFigure unavailable. Use the table row."},
      {"id":"reading","kind":"text","x":426,"y":132,"w":486,"h":246,"text":"A datum is the zero used to measure height. To compare sites at 15:00, both heights must use the same datum. The log records only the East height for that time."},
      {"id":"answer","kind":"text","x":48,"y":404,"w":864,"h":108,"text":"Open. Find the 15:00 West field-sheet reading and its datum, then compare it with the East reading on the same datum."}
    ]}
  ]
}
```

Save as `map.json`. Both drafts use the same answer IDs, so one map works for this pair.

```json
{
  "version":1,"items":[
    {"slide":"q01","item":"answer","sections":["am"]},
    {"slide":"q02","item":"answer","sections":["pm","am"]}
  ]
}
```

Save as `brief-patch.json` to try an edit after enrichment.

```json
{
  "version":1,"edits":[
    {"slide":"q01","item":"answer","text":"At 09:00, East was 4 cm above West on the shared datum."}
  ]
}
```

Run the imports to try both starting layouts, then use the authored drafts above to finish the pair.

```sh
printf '%s\n' '{"version":1,"section":"am","purpose":"Compare readings","observation":"East is higher at 09:00."}' > am-spec.json
reading-companion slides import harbor.study.md --out study-preview.slides.json
reading-companion slides import harbor.study.md --evidence am-spec.json --out morning-preview.slides.json

reading-companion slides enrich brief-draft.slides.json --study harbor.study.md --map map.json --out brief-read.slides.json
reading-companion slides enrich lesson-draft.slides.json --study harbor.study.md --map map.json --out harbor-lesson.slides.json
reading-companion slides edit brief-read.slides.json --patch brief-patch.json --out harbor-brief.slides.json
for deck in harbor-brief harbor-lesson; do
  reading-companion slides validate "$deck.slides.json"
  reading-companion slides export "$deck.slides.json" --out "$deck.pdf"
  reading-companion slides export "$deck.slides.json" --out "$deck.pptx"
done
```

Inspect the exports for question order, text fit, visible citations and separately editable text in PPTX. In the JSON, check that the edited `q01/answer` still references `am`, that `q02/answer` reads `pm` first, and that `datum` is in `evidence_study.terms`. PDF and PPTX export the authored pages without the three evidence keys. PPTX can also carry slide notes. The editable JSON and the recovery comment in a `.tex` export retain embedded evidence, including any original image bytes. Keep those files private and check content and permissions for the intended audience.

For an existing Beamer workflow continue using the slide harness's TeX checks, export and mapping. The reading companion can also make a static TeX export with `reading-companion slides export DECK.slides.json --out NEW.tex`. Give each test export its own fresh directory when it has image sidecars.
