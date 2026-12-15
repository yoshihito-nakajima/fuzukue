#!/usr/bin/env bash
set -euo pipefail

exe=$1
[[ $exe == /* ]] || exe=$PWD/$exe
stage=$2
mkdir -p -- "$stage/method/route/smoke" "$stage/book/cards" "$stage/slides/cards" "$stage/corpus/pool/claims"

# The packaged binary embeds the templates and the comment layer. Test the
# installed command with a PATH that cannot supply an interpreter.
export PATH=
"$exe" research-harness export-skills "$stage/skills"
for family in book literature method slide writing; do
    skill="$stage/skills/$family-harness"
    [[ -s "$skill/SKILL.md" && $(<"$skill/secretaire-path.txt") -ef "$exe" ]]
done
[[ -s "$stage/skills/writing-harness/assets/native-reader.html" ]]
[[ -s "$stage/skills/method-harness/assets/native.toml" ]]
shopt -s nullglob
legacy=("$stage"/skills/*-harness/scripts/*.py)
[[ ${#legacy[@]} == 0 ]]
shopt -u nullglob
"$exe" research-harness method --root "$stage/method" init
printf '%s\n' 'title: Release smoke' 'sections: []' > "$stage/method/route/smoke/route.yaml"
"$exe" research-harness method --root "$stage/method" check --route smoke
"$exe" research-harness method --root "$stage/method" html --route smoke
[[ $(<"$stage/method/out/smoke.html") == *'Release smoke'* ]]
"$exe" research-harness writing init "$stage/writing"
[[ -d "$stage/method/runs" && -f "$stage/writing/structure.yaml" ]]
"$exe" research-harness writing --root "$stage/writing" status
"$exe" research-harness writing --root "$stage/writing" fingerprints
"$exe" research-harness writing --root "$stage/writing" check --json
"$exe" research-harness writing --root "$stage/writing" build --no-pdf
[[ -s "$stage/writing/paper/cards.tex" && -s "$stage/writing/html/index.html" ]]
[[ $(<"$stage/writing/html/read.html") == *'<!-- comment-layer -->'* ]]
printf '%s\n' '<body>A synthetic reading page.</body>' > "$stage/page.html"
"$exe" research-harness comment-layer "$stage/page.html" --lang ja
[[ $(<"$stage/page.html") == *'<!-- comment-layer -->'* ]]

# A packaged Mac Dev installation has no separate fuzukue-cards command.
for deck in book slides; do
    printf "kind = '%s'\ntitle = 'Release smoke'\n" "$deck" > "$stage/$deck/deck.toml"
    printf '%s\n' 'sections:' '- title: Example' '  items: [example]' > "$stage/$deck/structure.yaml"
    printf '%s\n' '---' 'id: example' 'kind: definition' '---' 'Smoke card.' > "$stage/$deck/cards/example.md"
done
"$exe" research-harness book --root "$stage" structure book
"$exe" research-harness book --root "$stage" excerpt book --card example --out excerpt.json
[[ $(<"$stage/excerpt.json") == *'Smoke card.'* ]]
"$exe" research-harness slide --root "$stage" anchor slides --all
"$exe" research-harness slide --root "$stage" check slides
"$exe" research-harness slide --root "$stage" export slides --out deck.tex
"$exe" research-harness slide --root "$stage" map slides --tex deck.tex
printf 'name = "Smoke corpus"\n' > "$stage/corpus/harness.toml"
(
    cd "$stage"
    printf '%s\n' '---' 'id: example' '---' 'Example.' > corpus/pool/claims/example.md
    "$exe" research-harness literature --root corpus review-input --out check example
    printf '%s\n' 'CLAIM example | ok' > corpus/check/report
    "$exe" research-harness literature --root corpus record-review --manifest check/manifest.json --report check/report
    [[ $(<corpus/pool/reviews.yaml) == *'"pass"'* ]]
    "$exe" research-harness literature --root corpus status
    "$exe" research-harness literature --root corpus compare --json
    "$exe" research-harness literature --root corpus ledger --json
    "$exe" research-harness literature --root corpus export
    [[ -s corpus.fuzukue-literature.json ]]
)
