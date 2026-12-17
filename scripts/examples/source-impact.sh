#!/bin/sh
# Run from the source checkout with both binaries on PATH.
set -eu
examples=crates/fuzukue-reading/examples
study=$examples/references.study.md
fixtures=tests/fixtures/source-reference
scratch=$(mktemp -d source-impact.XXXXXX)
trap 'rm -r "$scratch"' EXIT HUP INT TERM

printf '%s\n' '{"version":1,"section":"chart","purpose":"Compare the readings."}' > "$scratch/spec.json"
reading-companion slides import "$study" --evidence "$scratch/spec.json" --out "$scratch/compact.slides.json" >&2
reading-companion slides enrich "$examples/references.slides.json" --study "$study" \
  --map "$examples/references.json" --images "$examples/beamer-columns" \
  --out "$scratch/expanded.slides.json" >&2
reading-companion slides validate "$scratch/compact.slides.json" >&2
reading-companion slides validate "$scratch/expanded.slides.json" >&2

rh() { fuzukue-server research-harness "$@"; }
trace() {
  rh source-impact "$1" --scope harbor-demo \
    --bind "study=study:$study" \
    --bind "compact=slide:$scratch/compact.slides.json" \
    --bind "expanded=slide:$scratch/expanded.slides.json" \
    --bind "method=method:$fixtures/method/route/demo/card/compare.md" \
    --bind "ledger=literature:$fixtures/literature/pool/records/harbor.yaml"
}

# Capture a phase 4 reference for the existing Literature record, then attach
# it to the Method question and connect that question to an expanded deck item.
printf '%s\n' '{"type":"evidence","id":"east-reading","field":"finding"}' |
  rh source-reference literature "$fixtures/literature/pool/records/harbor.yaml" \
    --scope harbor-demo --id ledger > "$scratch/citation.json"
python3 -c '
import json, sys
def point(source, **locator):
    return dict(source=source, locator=locator)
with open(sys.argv[1]) as file:
    citation = json.load(file)["reference"]
question = point("method", type="question", id="compare")
item = point("expanded", type="slide", id="compare", item="point")
seeds = [point("study", type="section", id="chart")] if sys.argv[2] == "forward" else [item]
json.dump(dict(seeds=seeds, links=[dict(dependent=question, source=citation),
    dict(dependent=item, source=question)]), sys.stdout)
' "$scratch/citation.json" forward > "$scratch/forward.json"
python3 -c '
import json, sys
with open(sys.argv[1]) as file:
    request = json.load(file)
request["seeds"] = [request["links"][1]["dependent"]]
json.dump(request, sys.stdout)
' "$scratch/forward.json" > "$scratch/reverse.json"

trace forward < "$scratch/forward.json" > "$scratch/forward-result.json"
trace reverse < "$scratch/reverse.json" > "$scratch/reverse-result.json"
python3 -c '
import json, sys
for name, expected in zip(sys.argv[1:], [{"study", "compact", "expanded"}, {"study", "expanded", "method", "ledger"}]):
    with open(name) as file:
        report = json.load(file)["report"]
    assert expected <= {row["point"]["source"] for row in report["points"]}
    print(json.dumps({"files_checked": report["files_checked"], "bytes_read": report["bytes_read"],
                      "points": len(report["points"]), "links": len(report["links"])}))
' "$scratch/forward-result.json" "$scratch/reverse-result.json"
