# reading-companion でスライドを編集する

同じ原稿から発表・学習・付録を選び、図と注釈を保って配置を替えるには [Slide Harness の組み替え手順](slide-harness-layouts.md) を参照。`slides compose` で編集用 v1 を生成し、`slides check` で根拠とレイアウトを照合できる。

個人用の正本は UTF-8 の [`*.slides.json` v1](slide-format.md)。元の TeX や study も手元に残す。出力先には既存のディレクトリ内の新しい名前を指定する。上書きはしない。

```sh
reading-companion slides --help
reading-companion slides import talk.tex --images figures --out talk.slides.json
reading-companion slides import lesson.study.md --out lesson.slides.json
reading-companion slides validate talk.slides.json
```

- TeX は静的に読み、組版を近似する。マクロの実行、別原稿の読み込み、通信は行わない。未知の命令や外部パスは `raw` と警告を残し、パスの一部を伏せる。
- `--images figures` は `\includegraphics{plot/a.png}` に対して `figures/plot/a.png` の読み込みを許可する。許可した PNG・JPEG だけを置く。省略時は未添付の枠が残る。指定時に対象が欠けている場合は失敗する。画像は各 8 MiB、合計 20 MiB まで。画像と出力の経路にはシンボリックリンクを使わない。
- study では出典、参照位置、利用条件を保持する。収録許可の明示がない原文・引用・対訳・注記は除外し、該当ページに `warning` を残す。参照 PDF は開かない。

## 根拠を 1 枚にまとめる

`slides import INPUT.study.md --evidence SPEC.json [--images DIR] --out NEW.slides.json` は、検証済みの study v1 から指定した節だけを 1 枚にする。`--evidence` を省くと従来どおり全節を変換し、長い講義は複数枚に分ける。どちらも編集用のスライド v1 を出力する。

リポジトリのルートから、[架空の観測実習](../crates/fuzukue-reading/examples/evidence.study.md) と [1 枚分の指定](../crates/fuzukue-reading/examples/evidence.json) を使って試せる。図は同梱の架空の棒グラフを使う。

```sh
examples=crates/fuzukue-reading/examples
out=$(mktemp -d ./evidence.XXXXXX)
reading-companion slides import "$examples/evidence.study.md" \
  --evidence "$examples/evidence.json" --images "$examples/beamer-columns" \
  --out "$out/bays.slides.json"
reading-companion slides validate "$out/bays.slides.json"
reading-companion slides export "$out/bays.slides.json" --out "$out/bays.pdf"
reading-companion slides export "$out/bays.slides.json" --out "$out/bays.pptx"
```

図を収録しないときは `image` と `--images` を省く。次の例では日誌の参照位置とページを残し、右側に記入欄を作る。

```sh
echo '{"version":1,"section":"logbook","purpose":"測定位置を確かめる","explanation":""}' > "$out/locator.json"
reading-companion slides import "$examples/evidence.study.md" \
  --evidence "$out/locator.json" --out "$out/logbook.slides.json"
```

指定ファイルは UTF-8 の JSON オブジェクト（64 KiB まで）。必須項目は `version`（整数 1）、`section`（`sections[].id` と完全一致する文字列）、`purpose`（自分で書いた目的）。節の番号や見出しでは選べない。study 全体の検証後に対象を選ぶ。未知のキー、重複、`null`、不明な ID、収まらない本文はエラーになり、出力を作らない。

| 配置 | 入力と編集 |
| --- | --- |
| 上段 | 節のタイトル、出典名と `source.url`、目的。`context` に `{"label":"観測方法","url":"https://example.org/method"}` 形式の補足リンクを 2 件まで追加できる。リンクは HTTP(S) のみ。 |
| 左 | `figure`、`source.location`、ページを参照箇所に残す。`annotation` は自分で書く図注。画像なしなら「図版未添付」と明記する。PDF の相対パスは `study.pdf` に残す。 |
| 右 | `explanation` 省略時は節の `lecture` 全文、指定時はその文だけを表示する。空文字は記入欄。`observation`（観察）と `hypothesis`（仮説）は別々の欄で、省略時は空欄。講義からの推測や分類はしない。 |
| 下段 | 出典の利用条件と、画像を指定した場合は図版の利用条件。原文・引用・対訳・ノートは全節変換と同じ収録判定を使う。 |

阻害剤の教材なら、根拠資料の節の実際の ID を `section` に写し、`purpose` に比較の目的、`context` に製品ページなどの補足リンクを置く。図で確かめた記述だけを `observation` に、今回への予想は `hypothesis` に分ける。未確認なら記入欄のまま残す。潮位の教材と同じ指定を使え、章名や講義の定型句には依存しない。旧形式の比較表の認識は `study-print` に限る。

**図版の収録は別途許可を確かめる。** `image` を指定するときは `{"file":"tide-bars.png","permitted":true,"rights":"架空教材の図を再利用可"}` のようにファイル名、許可の明示、根拠を記す。加えて節の `source.rights` が既存の収録許可条件（`原文・訳文の収録可`、その直後に全角括弧で根拠を添えたもの、または `架空の教材。転載・改変可。`）を満たす必要がある。本文の許可だけで図の使用権は判断できない。指定ファイルにも収録できる文だけを書く。

`--images` には許可した画像だけを置いたディレクトリを渡す。配下の相対 PNG・JPEG 名だけを受け付け、シンボリックリンク、親参照、URL、欠落・破損した画像は拒否する。1 枚 8 MiB、各辺 8,192 px、800 万画素まで。画像全体を縦横比を保って配置し、元のバイト列を正本に埋め込む。リンク先の取得、参照 PDF の読み込みは行わない。

例のスライド ID は `bays:1`。後述のパッチ形式で `annotation`、`explanation`、`observation`、`hypothesis` などを個別に編集できる。変換時には 10 pt まで縮小しても収まらない欄をエラーで知らせる。長い講義は原稿を残したまま、短い説明を `explanation` に明記するか、全節変換を使う。折り返しは概算で、編集後の収まりは出力先でも確認する。

## 既存のスライドに参照先を付ける

`slides enrich DECK.slides.json --study INPUT.study.md --map MAP.json [--images DIR] --out NEW.slides.json` は、紙面、ページ数、発表メモを保ったまま、読書用の節と用語集を [追加フィールド](slide-format.md#項目から読む埋め込み教材) に保存する。通常の `slides import` には影響しない。

次の例は[架空の 2 ページ](../crates/fuzukue-reading/examples/references.slides.json)に、[教材](../crates/fuzukue-reading/examples/references.study.md)から 2 つの出典と補足 1 節を添える。同じ項目 ID の `point` に対して、1 枚目では日誌、2 枚目では図集を先に読む。[指定ファイル](../crates/fuzukue-reading/examples/references.json)は次の内容。

```json
{
  "version": 1,
  "items": [
    {"slide":"compare","item":"point","sections":["log","chart"]},
    {"slide":"next","item":"point","sections":["chart","log"]}
  ],
  "include": ["method"],
  "figures": [
    {"section":"chart","file":"tide-bars.png","permitted":true,"rights":"架空の実習図。自作のため使用可。"}
  ]
}
```

リポジトリのルートで実行する。

```sh
examples=crates/fuzukue-reading/examples
out=$(mktemp -d ./references.XXXXXX)
reading-companion slides enrich "$examples/references.slides.json" \
  --study "$examples/references.study.md" --map "$examples/references.json" \
  --images "$examples/beamer-columns" --out "$out/read.slides.json"
reading-companion slides validate "$out/read.slides.json"
reading-companion slides export "$out/read.slides.json" --out "$out/show.pdf"
reading-companion slides export "$out/read.slides.json" --out "$out/show.pptx"
```

- 教材はフェンス付き Study v1 全文で 1 MiB、指定ファイルは UTF-8 JSON で 64 KiB まで。`version` と `items` は必須。`slide` と `item` は既存の ID の組で指定し、`sections` に節 ID を読みたい順に 1 件以上並べる。`include` は項目に結び付けない補足の節 ID。両方を合わせて 1 節以上選ぶ。同じ項目の二重指定、同じ項目内の重複、補足との重複、未知のキーや ID はエラーになる。
- 選んだ節だけを各 1 回、教材の順で保存する。講義の実測・仮説の表現、図表の説明、出典、位置、ページ、URL、用語集全体と別名を保つ。日誌のように収録許可の明示がない節は、原文・引用・対訳・注記を省く。指定しなかった風向の節は保存しない。
- 図が不要なら `figures` と `--images` を省く。図は選んだ節につき 1 点まで。上記の 1 枚変換と同じく、節の収録許可に加えて図ごとの `permitted: true` と空でない `rights` が必要。`file` は許可したディレクトリ配下の相対 PNG・JPEG 名。指定があって読み込めない場合は出力を作らない。
- 教材の PDF パス、関連原稿のパス、指定した画像のファイル名は追加しない。URL や教材内のファイルを開くこともない。既存の原稿・自由文・画像の付随情報すべてを匿名化する機能はないため、これらも事前に確認する。埋め込み済みの正本への再適用は拒否する。参照先を選び直す場合は元の正本と更新した指定ファイルを使う。

## 人や AI が書くパッチ

スライドと項目の `id` を正本から拾い、同じ組への変更を一つにまとめる。下の例は図の移動・拡縮・切り抜きと結論の書き換えを同時に行う。

```json
{
  "version": 1,
  "edits": [
    {"slide":"measure","item":"bars","x":48,"y":144,"w":432,"h":252,"crop":[0.05,0.08,0.05,0.08]},
    {"slide":"measure","item":"result","text":"8 mm 伸びた"}
  ]
}
```

- `x,y,w,h` は左上原点の 960 × 540 ポイント上の絶対値。`rotate` は時計回りの度数。`crop` は元画像の左・上・右・下から除く割合で、解除は `[0,0,0,0]`。`group` はグループ名、解除は空文字。移動する項目はグループ内でも個別に指定する。
- `text` は `text`・`note`・`math` の本文用。study の出典名・参照位置・利用条件は保護される。省略した値、重なり順、画像、出典、追加メタデータは維持される。
- パッチは 1 MiB、1～10,000 件。未知のキーや ID、同じ対象の重複、空の変更、`null`、不正な寸法などが一つでもあれば全件を破棄し、新規ファイルも作らない。失敗時の終了コードは 1。

## 架空の教材で表示を確認する

リポジトリのルートで実行する。再実行時は別の空の出力先を使う。

```sh
cargo build --offline --locked -p fuzukue-reading --bin reading-companion
bin=target/debug/reading-companion
fixture=crates/fuzukue-reading/tests/fixtures/slides
out=$(mktemp -d ./slides-review.XXXXXX)
"$bin" slides edit "$fixture/growth.slides.json" --patch "$fixture/growth.patch.json" --out "$out/new.slides.json"
"$bin" slides validate "$out/new.slides.json"
for ext in pdf pptx tex; do
  "$bin" slides export "$out/new.slides.json" --out "$out/show.$ext"
done
"$bin" slides import "$out/show.tex" --out "$out/reloaded.slides.json"
echo "$out"
```

1 枚目の棒グラフは橙色の外枠が切れ、矢印の右に「8 mm 伸びた」が見える。下端の出典リンク、PowerPoint での図とラベルのグループ、2 枚目の濃紺の背景と日本語の折り返しも確認する。

`validate` は正本の構造と値に加え、埋め込み教材の参照関係・収録許可・参照図の復号も検査する。紙面の画像の復号や文字数など[出力先固有の制約](slide-export.md)は書き出し時に検査する。日本語の表示は閲覧環境のフォントにも依存する。

**配布前に権利と内容を確認する。** 切り抜きの外側の画素は残る。発表ノートは PPTX に入り、PDF には入らない。TeX は同じディレクトリに画像を `slide-<SHA256>.png` または `.jpg` で新規作成する。既存の同名画像があれば失敗する。末尾の復元コメントにはノートや画像を含む正本が入る。手修正した TeX は整合性検査で止まるため、変更は正本に反映する。
