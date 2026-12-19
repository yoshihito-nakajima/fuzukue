# Slide Harness で同じ原稿を組み替える

発表と学習用の原稿を一度書き、必要なページを選び、別のレイアウトでもう一度組む。成果物は既存の [スライド v1](slide-format.md) で、1 枚ずつ画像に固めない。タイトル、本文、図、枠、番号、出典、発表メモはそれぞれ編集できる。既存の `import`、`enrich`、`edit`、`validate`、`export` は [CLI ガイド](slides-cli.md) を参照。

## 架空例で 2 種類の発表資料を作る

[空色しおりの例](../crates/fuzukue-reading/examples/harness/)は架空の製品、経路、原著の図一覧、選んだ図の詳細、原文と訳の読み合わせ、付録を含む。図は既存の架空教材の棒グラフを色の区画に見立てたもの。図 1 A の「01 先行情報と予想」「02 観察結果」「03 解釈と不確かさ」は原稿側の記入例で、別の題材なら名前、数、並びを変えてよい。

依存物が揃ったリポジトリのルートから実行する。以下は同じシェルで続ける。

```sh
cargo build --offline --locked -p fuzukue-reading --bin reading-companion
bin="${CARGO_TARGET_DIR:-target}/debug/reading-companion"
examples=crates/fuzukue-reading/examples
h="$examples/harness"
out=$(mktemp -d ./harness.XXXXXX)
for layout in figure-left stacked; do
  "$bin" slides compose "$h/atlas.json" --study "$h/atlas.study.md" \
    --view "$h/presentation.json" --layout "$h/$layout.json" \
    --images "$examples/beamer-columns" --out "$out/$layout.slides.json"
  "$bin" slides check "$h/atlas.json" --study "$h/atlas.study.md" \
    --view "$h/presentation.json" --layout "$h/$layout.json" \
    --images "$examples/beamer-columns" --base "$out/$layout.slides.json"
  "$bin" slides validate "$out/$layout.slides.json"
  for ext in pdf pptx; do
    "$bin" slides export "$out/$layout.slides.json" --out "$out/$layout.$ext"
  done
done
for view in study appendix; do
  "$bin" slides compose "$h/atlas.json" --study "$h/atlas.study.md" \
    --view "$h/$view.json" --layout "$h/figure-left.json" \
    --images "$examples/beamer-columns" --out "$out/$view.slides.json"
done
echo "$out"
```

発表は 4 枚、学習用は読解ページを加えた 5 枚、付録だけなら 1 枚。発表の 3 枚目は全図、4 枚目は A の拡大。左図版では説明が右に縦並び、上下配置では図の下に説明が 3 列に並ぶ。番号 1 が青い区画の上に残ること、スライド ID `detail-a` と項目 ID `result` が共通であることを確かめる。

## 入力の分担

各 JSON は UTF-8、`version: 1`、最大 1 MiB。未知のキー、重複、明示した null はエラー。新しい ID は半角英数字と `._-` の 1～96 文字で決め、ページ番号や配置順から作らない。Study の節 ID は元の値を用いる。

| ファイル | 編集する内容 |
| --- | --- |
| [atlas.study.md](../crates/fuzukue-reading/examples/harness/atlas.study.md) | フェンス付き Study v1。節、出典名、参照位置、ページ、URL、利用条件、原文、訳、解説、読書用の注記、用語集。 |
| [atlas.json](../crates/fuzukue-reading/examples/harness/atlas.json) | `id`、`title`、`study_id`、`study_sha256`、図の一覧と `slides`。各ページは `id`、`title`、発表用の `notes`、任意の `visual`、`fields`。 |
| [presentation.json](../crates/fuzukue-reading/examples/harness/presentation.json)・[study.json](../crates/fuzukue-reading/examples/harness/study.json)・[appendix.json](../crates/fuzukue-reading/examples/harness/appendix.json) | `id` と、出したいページ ID を出力順に並べた `slides`。付録を末尾に足す場合もこの配列だけを変える。同じページを別の版で再利用できる。 |
| [figure-left.json](../crates/fuzukue-reading/examples/harness/figure-left.json)・[stacked.json](../crates/fuzukue-reading/examples/harness/stacked.json) | テンプレートの ID、背景、役割ごとの配置と書式、注釈の書式。 |

### 欄を埋める

`fields` の各欄には `id`、配置の役割 `role`、表示名 `label`、状態 `state` を付ける。スライド内で `title`、`figure`、`credit` は予約済み。未確認なら `unknown` のままにする。空欄には「未確認」と下線が出る。確認後、観察は `observed`、予想や解釈は `inferred` とし、文と 1 件以上の根拠を一緒に入れる。自動で推測しない。

```json
{"id":"result","role":"detail","label":"02　観察結果","state":"observed",
 "text":"青い区画は図の左側にある。",
 "refs":[{"section":"plate","figure":"Fig1","panel":"A"}]}
```

`refs` は節だけでもよい。図 ID とパネル ID は該当する場合だけ付ける。ページと参照位置は節から得る。複数の参照は記載順を保ち、先頭の節の URL を項目のリンクにする。異なるパネルが同じ節を指す場合、`locators` には両方を残し、読書用の `evidence_sections` には節を 1 回だけ入れる。

自作の文の代わりに `"read":"original"`、`"read":"translation"`、`"read":"commentary"` で 1 節の原文・訳・解説（`lecture`）を別々の欄に取り込める。`text` は省く。欠落・許諾なしの原文や訳を要求したら停止する。代わりに所在と未確認の欄を残す。手入力の文章、発表メモ、URL の適否は著者が確認する。

### 図と注釈

`figures` は節につき 1 画像。`file` は明示した `--images` 配下の相対 PNG/JPEG。節の転載許可に加えて図の `permitted:true` と根拠を記した `rights` が必要。画像が不要なら `visual` と `--images` を省ける。選択したページで使う画像だけを読む。

- `panels.A` は元画像から左・上・右・下を各何割切り取るか。全図では `visual.panel` を省く。別の詳細ページを作る場合も同じ図 ID を使う。
- `marks[].bounds` は**切り抜き前**の画像の左上を原点とする `[x,y,幅,高さ]` の割合。`marker` は正の番号、`note` は文章を `text` に入れる。`rect`、`highlight`、`arrow` は文字なし。表示する ID を `visual.marks` で選ぶ。範囲外の印は捨てずにエラーにする。
- 図は縦横比を保って枠に収める。番号と枠は画像に焼き込まない。正本のエディタと `slides edit` では図の移動・拡縮・切り抜きに追従し、印だけの移動も元画像の座標に戻す。図の回転には未対応。PPTX では図と印を独立したオブジェクトにする。PowerPoint 内で移動するときは図と印を一緒に選び、切り抜き直したら印の位置を確認する。

## レイアウトだけを追加する

`slots` のキーは役割名。各 `rect` は 960 × 540 pt、左上原点の `[x,y,幅,高さ]`。`style` には `font_size`、`color`、`fill`、`bold`、`align` を指定できる。背景色・文字色・塗りは `#RRGGBB`、塗りなしは `none`。図の枠は `figure`、図の出典は `credit`、印の書式は `annotations` の種類別に指定する。同じページで同じ枠を複数の欄に使えば重なりとして検出する。別ページの役割同士なら同じ場所を使える。

左図版のテンプレートを複製して図と文章の左右を入れ替える例。ここだけ JSON の編集に Python 3 を使う。手で編集してもよい。

```sh
python3 - "$h/figure-left.json" "$out/figure-right.json" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as source:
    layout = json.load(source)
layout["id"] = "figure-right"
for name in ("figure", "point", "detail", "caution"):
    rect = layout["slots"][name]["rect"]
    rect[0] = 960 - rect[0] - rect[2]
with open(sys.argv[2], "x", encoding="utf-8") as dest:
    json.dump(layout, dest, ensure_ascii=False, indent=2)
PY
"$bin" slides compose "$h/atlas.json" --study "$h/atlas.study.md" \
  --view "$h/presentation.json" --layout "$out/figure-right.json" \
  --images "$examples/beamer-columns" --out "$out/right.slides.json"
```

同じ原稿・選択・図で `--layout` だけを替える。変換前に点検するには `compose` を `check` に替え、`--out` を外す。`unmapped` は該当する役割を追加し、`collision` は表示された 2 項目を離す。`overflow` は枠を広げるか、原稿を分割する。折り返しと高さは PDF と PPTX の書き出し処理に合わせた見積もりで、表示先のフォントや文字送りまでは保証しない。

## 手直しを引き継ぐ

自動生成したままの正本を `--base` 用に残し、複製を編集する。ここでは 4 枚目の観察欄を直し、上下配置に切り替える。

```sh
printf '%s\n' '{"version":1,"edits":[{"slide":"detail-a","item":"result","text":"02　観察結果  [観察]\n左側に青い区画がある。"}]}' > "$out/patch.json"
"$bin" slides edit "$out/figure-left.slides.json" --patch "$out/patch.json" \
  --out "$out/draft.slides.json"
"$bin" slides compose "$h/atlas.json" --study "$h/atlas.study.md" \
  --view "$h/presentation.json" --layout "$h/stacked.json" \
  --images "$examples/beamer-columns" --base "$out/figure-left.slides.json" \
  --edited "$out/draft.slides.json" --out "$out/merged.slides.json"
```

- 変更前の生成物・手直しした版・新しい生成物を比較する。本文、書式、位置、切り抜き、番号の位置、発表メモなどの差分を同じ ID に適用する。次回は新しい手直し前の生成物（ここでは `stacked.slides.json`）と `merged.slides.json` を組にする。版の選択 ID は保つ。
- 元と手元で同じ値を別々に変更した場合、手直しした項目がなくなった場合、根拠や図の差し替え、項目の追加・削除・並べ替えなど安全に引き継げない変更は `conflict` で停止する。両方を残し、該当 ID の原稿・選択・レイアウトに意図を反映して別名で生成する。新しい生成物だけでは既存コピーの編集は検出できない。PPTX の変更を逆輸入する機能はない。
- 手直しは表示の変更。観察と推論の区分、空欄の確定、引用や参照先の訂正は内容 JSON または Study で行う。元の原稿も作業中のコピーも上書きしない。出力名は毎回新しくする。

## 根拠と配布前の確認

```sh
shasum -a 256 "$h/atlas.study.md" "$examples/beamer-columns/tide-bars.png"
cargo test --offline --locked -p fuzukue-reading --lib slide_harness
cargo test --offline --locked -p fuzukue-reading --test slides_cli
```

- 照合は Study 全体のバイト列と、表示対象の元画像ごとに行う。改行の変更も検出する。`stale` が出たら出典、許諾、節、パネルの範囲、印の位置、訳と解釈を読み直し、承認した内容だけの `study_sha256`・図の `sha256` を小文字の 64 桁で更新する。自動更新しない。以前の生成物との一致確認には `slides check ... --base 正本.slides.json` を使う。通常の `validate` や `export` は元ファイルを読み直さない。
- Study の PDF や関連原稿を開かず、URL にアクセスしない。原稿内のローカルパスやリンクを介したファイル参照は避ける。画像の許諾・容量・パス規則は [enrich と共通](slides-cli.md)。正本には選択した節、用語集、許諾済みの原文や訳、元画像を含む。正本と復元用コメント付き TeX は個人用。
- 配布する PDF と PPTX にも、紙面の文章、リンク、代替説明、図の切り抜き外の画素が残り得る。発表メモは PPTX に入る。引用や訳を紙面に出した版、画像の付随情報、手入力の個人情報を特に確認する。PDF の描画と PPTX の図・文字・枠・ノートを出力先でも点検する。
