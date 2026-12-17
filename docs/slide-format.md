# 編集用スライド v1

正本は UTF-8 の `*.slides.json`。例は[架空の潮位観測](../crates/fuzukue-reading/tests/fixtures/tide.slides.json)。原稿と出力は個人用として扱う。JSON と Beamer のコメントには、発表画面に現れないノート、出典、利用条件、画像の元バイト列、追加のメタデータも含まれる。トリミングした領域の外側も残る。配布には別途、権利と内容の確認が必要になる。

## 読み書きと編集

`fuzukue_reading::deck` の関数はメモリ内で動作し、失敗時に `anyhow::Error` を返す。外部入力には検証を含む `parse` を使う。

```rust
use fuzukue_reading::deck::{self, Alignment, Editor, Item, Slide};

fn edit(input: &str) -> anyhow::Result<(String, deck::BeamerBundle)> {
    let mut editor = Editor::new(deck::parse(input)?)?;
    editor.add_slide(Slide::new("review", "復習"))?;
    let mut label = Item::new("label", "text", [40., 32., 480., 60.]);
    label.text = "測定位置をそろえたか".into();
    editor.add_item("review", label)?;
    editor.add_item("review", Item::new("box", "rect", [48., 120., 400., 200.]))?;
    let ids = &["label", "box"];
    editor.align_items("review", ids, Alignment::Left)?;
    editor.group_items("review", ids, "question")?;
    editor.move_items("review", ids, 12., 8.)?;
    editor.scale_items("review", ids, 1.1, 1.1)?;
    editor.undo()?;
    editor.redo()?;
    let deck = editor.into_deck();
    Ok((deck::to_json(&deck)?, deck::to_beamer_with_assets(&deck)?))
}
```

- 空の原稿は `Deck::new(title)` で作る。追加は末尾。`reorder_slide(id, index)` と `reorder_item(slide, id, index)` の添字は移動後の位置で 0 始まり。削除は `remove_slide` と `remove_item`。ID は呼び出し側が決め、移動や削除で振り直さない。
- 複数選択には対象 ID を明示する。グループは選択の復元用で、空文字を指定すれば解除できる。整列は回転前の選択範囲の左・中央・右、上・中央・下に合わせる。拡縮は左上を固定し、各枠の位置と寸法に反映する。文字サイズは維持する。画像の切り抜きは `editor.crop("s", "photo", Some([0.1, 0., 0., 0.2]))?`、解除は `None`。
- 公開フィールドを直接編集できる。履歴に残す場合は `Editor::change` に `&mut Deck` を受け取って `Result<()>` を返す処理を渡す。検証に失敗した変更は反映しない。履歴は前後合わせて 50 件・64 MiB まで。保存時には含めない。

## JSON

```json
{"version":1,"title":"例","slides":[{"id":"s1","title":"目的","notes":"","background":"#FFFFFF","items":[{"id":"label","kind":"text","x":36,"y":24,"w":840,"h":64,"text":"潮位を比べる"}]}]}
```

全体の必須キーは `version`（整数 1）、`title`、`slides`。スライドの必須キーは `id` と `items`。省略時の `title` と `notes` は空文字、`background` は白。スライド名は管理用。紙面に出す見出しも独立した項目として置く。全体、スライド、項目の追加フィールドはそれぞれ `extra` に保持し、保存時に元の階層に戻す。組み込みキーとの衝突はエラー。

|項目のキー|内容|
|---|---|
|`id`, `kind`|必須。ID は空白だけを除く 1～256 バイトの文字列。スライド ID は原稿内、項目 ID はスライド内で一意。種類は `text`, `image`, `rect`, `arrow`, `note`, `math`, `raw`, `highlight`。項目の `note` は紙面に出す注釈。|
|`x`, `y`, `w`, `h`|必須。960 × 540 ポイント、左上原点、右・下が正。位置は ±4096 以内、幅・高さは 0.01～4096。配列の後ろほど手前。|
|`text`, `font_size`, `bold`, `align`|既定は空文字、20 ポイント（1～512）、false、`left`。ほかに `center`, `right`。|
|`color`, `fill`, `rotate`|色は `#RRGGBB`。既定は黒、塗りなしの `none`、中心回り時計方向に 0 度（±36000 以内）。|
|`group`, `link`, `source`|既定は空文字。グループ ID、HTTP(S) URL（8192 バイト以内）、人が読める出典・位置。|
|`src`, `crop`|画像だけに指定できる。`data:image/png;base64,...` または `data:image/jpeg;base64,...`。未添付は省略可。切り抜きは元画像から除く左・上・右・下の割合。各値は 0 以上、対辺の和は 1 未満。|

JSON は 32 MiB、深さ 32、配列とオブジェクトの合計 50,000、構造記号のカンマとコロンの合計 600,000 まで。最大 512 枚、各 1,024 項目、全体 10,000 項目。タイトル、ノート、本文、出典は各 256 KiB まで。画像は復号後 8 MiB、各辺 8,192 px、16,777,216 画素まで。型・コンテナ・寸法を検査する。画素の完全な復号や付随データの除去は行わない。

## Beamer

`from_beamer(tex)` は 4 MiB までの一般の TeX を静的に読む。[Slide harness](slide-harness.md) の `\frame{\titlepage}`、`\begin{frame}[fragile]{見出し}`、`\frametitle`、節、本文、箇条書き、書式付き文字、数式、`\href`、`\note` に対応する。フレーム直後のノートもそのページに連結する。`% slide-id:` 以降の項目には ID・リビジョンと `% source:` の位置を付ける。カードの保存先は取り込まず、絶対パスの出典は末尾のファイル名と範囲に絞る。本文や未対応の環境にある一般的な絶対ファイル引数も伏せる。任意の自由文に対する匿名化は保証しない。

本文、太字、リンク、インライン数式は個別に編集できる項目に分け、幅が収まる限り同じ行に置く。原稿の単一の改行は空白として扱う。箇条書きの各項目、空行、明示的な改行、別行立ての数式で行を分ける。字幅は概算で、行に収まらないときは項目の境界で折り返す。長い単独の項目や複雑な数式は枠からはみ出すことがある。

静的な 2 段組みは `\begin{columns}…\end{columns}` または `\columns…\endcolumns` で指定できる。中では `\begin{column}{.43\textwidth}…\end{column}` と `\column{.52\linewidth}…` を混在させられる。幅は `\linewidth` または `\textwidth` の正の割合で、2 段の合計は 1 以下。段組みのオプションは `onlytextwidth` と相対指定の `totalwidth=`、縦揃えは `t`・`T`・`c`・`b` に対応する。縦揃えの指定がなければ上揃えとし、段の間に余白を確保する。

左右の項目には読み込み順で ID を付け、それぞれの段の範囲に配置する。固定長、入れ子、未対応の段数やオプションを含む段組みは、警告付きの単一の `raw` 項目として残す。未対応の段組み内の画像は解決しない。対応する段内の画像は、相対指定の `width=` を使い、縦横比を保って段に収める。未対応の画像オプションは元の TeX と警告を画像項目に残す。左右は独立して積み上げ、続く本文は高い方の段の後に置く。収まらなければ内容を縮め、極端に密な場合はエラーになる。寸法と折り返しは静的な概算。

合成画像を含む[架空の潮位観測の Beamer 原稿](../crates/fuzukue-reading/examples/beamer-columns/tide.tex)で読み込みと書き出しを試せる。例のディレクトリで、ビルド済みの `reading-companion` に次の引数を渡す。

```sh
reading-companion slides import tide.tex --images . --out tide.slides.json
reading-companion slides export tide.slides.json --out tide.pdf
reading-companion slides export tide.slides.json --out tide.pptx
reading-companion slides export tide.slides.json --out tide-bundle.tex
```

オーバーレイの展開はしない。未知のマクロや TikZ などは編集できる `raw` と警告を残す。通常のコメントは除く。壊れた区切り、深さ 64 を超える引数、32 段を超えるリストはエラーになる。読み込みも書き出しも TeX を実行しない。

```rust
let deck = deck::from_beamer_with_resolver(tex, |name| Ok(approved.get(name).cloned()))?;
let bundle = deck::to_beamer_with_assets(&deck)?;
assert_eq!(deck::from_beamer(&bundle.tex)?, deck);
```

`approved` は事前に利用を認めた画像名と `Vec<u8>` の対応表。コールバックに渡すのは単純な相対 PNG / JPEG 名だけ。許可済み画像の合計は 20 MiB まで。ファイルを扱う側でも、ルート外への参照、シンボリックリンク、過大な読み込みを防ぐ。`None` や既定の読み込みでは未添付を表示する。ネットワーク取得やパスの自動読み込みはない。

- `to_beamer(&deck)` の戻り値は単一の文字列。画像は未添付表示になり、復元用コメントには元データが残る。画像を組版するときは `to_beamer_with_assets` を使い、`tex` と `assets` の各ファイルを同じ新規ディレクトリに保存する。ファイル名は SHA-256 から生成し、同一画像はまとめる。既存ファイルは上書きしない。
- 日本語 upLaTeX / dvipdfmx 用。Beamer、bxdpx-beamer、pxjahyper、TikZ が必要。PNG の組版用コピーからは解像度チャンク `pHYs` を取り除く。620 × 640 px、360 dpi の例でも、組版用コピーの自然寸法と `graphicx` の `bb` が一致する。画素データと復元用コメントの元バイト列は保持する。画像の `bb` は明記するため、`extractbb` や事前の `.xbb` 作成は不要。通常は `uplatex -no-shell-escape slides.tex` を 2 回通して位置を確定し、`dvipdfmx slides.dvi` で PDF を作る。
- 出力は枠でクリップし、書体や長い行の折り返しは環境で変わる。明示的な改行がある項目は一定のベースライン間隔で組み、最終行の深さを含めた組版結果が枠を超える場合は全体を縮める。本文とノートはエスケープする。数式は `$\Delta h=h_1-h_2$` のような標準のギリシャ文字を含む、許可した記号とコマンドだけを組版する。その他の数式と raw は未変換表示になる。
- 本体は 16 MiB、復元コメントを含む入力は 64 MiB まで。末尾の `% fuzukue-slides-v1` 以下は完全な JSON の Base64 と、本体・JSON に対する SHA-256。これは整合性検査用で、署名や暗号化の機能はない。手で TeX を変更して不一致になった場合はエラーになる。元の JSON に変更を反映するか、別の写しでコメント末尾をマーカーから削除して静的に読み直す。後者では生成済みの TikZ も raw 扱いとなる。

## Literature の study v1

`from_study(input)` には [study v1](study-export.md) のフェンスを含む全文を渡す（1 MiB まで）。既存の読書用検証を通し、節ごとに章と見出しを目的欄、出典名と URL を上段、図の注釈と参照箇所・ページを左、講義本文を右、利用条件を下段に置く。図がない場合は参照箇所だけを示す。PDF の読み込み、図の捏造、実験結果の補完は行わない。

長い講義は 1 行 26 文字・11 行を目安に続きのページへ分ける。各ページで出典を維持し、`explanation` の本文を順につなげると元の講義に戻る。見出しや注記の枠は 10 ポイントまで縮小し、収まらない場合はエラーで知らせる。字幅は概算。節 ID は 200 バイト、出典や目的などの見出しは各 4096 バイトまで。

私的印刷と同じ収録許可の明示がある場合だけ、各節の先頭ページでノートを `notes`、原文・引用・対訳を `excerpts` に保持する。収録できない記載があれば除外し、スライドの `warning` に理由を残す。用語集や関連原稿はスライドに展開しない。元の study は別に保管する。

## 項目から読む埋め込み教材

既存の紙面に、項目からたどれる私的な参照先を加える。作成例は [slides enrich](slides-cli.md#既存のスライドに参照先を付ける) を参照。スライドのバージョンは 1 のまま。以下の 3 キーは Rust の `extra` に保持し、JSON では指定の階層に直接置く。

|位置とキー|内容|
|---|---|
|原稿の `evidence_study`|フェンスなしの [Study v1](study-export.md) オブジェクト。`version`、`id`、`title`、`terms`、`sections` を書く。用語・別名・定義を保持し、用語がなければ `terms: []`。関連ファイルの `related` とローカルの `source.pdf` は収録しない。|
|原稿の `evidence_figures`|任意。節 ID をキー、`{"src":"data:image/png;base64,...","rights":"自作の図","permitted":true}` を値とするオブジェクト。JPEG は `data:image/jpeg;base64,`。1 節につき 1 点。節の `figure` は従来どおり図表の説明文。|
|項目の `evidence_sections`|任意。例は `["chart","log"]`。読みたい順に、収録した節の ID を重複なく 1 件以上並べる。別の項目やページでも同じ節を参照できる。|

`evidence_study` がないときは残りの 2 キーも省く。手書きの正本も読み込み・保存時に検証する。重複した JSON キー、キーの階層違い、存在しない節、許可のない抜粋・図、不正な URL や画像はエラー。旧来の `slide.study.section` は埋め込み範囲の外を指してもよい。無関係な本文を補うために別の節を自動選択することはない。

### Rust での読み方

外部 JSON は `fuzukue_reading::deck::parse` で読む。`deck::read_evidence(deck: &deck::Deck) -> anyhow::Result<Option<deck::Evidence>>` は参照先と収録権限を再検証し、所有権のある読み取り用データを返す。埋め込みなしは `Ok(None)`、不正な場合は `Err`。同じ原稿内で使い回し、参照内容を変更したら取り直す。

```rust
use fuzukue_reading::deck;

fn references(input: &str, slide_id: &str, item_id: &str) -> anyhow::Result<Vec<String>> {
    let deck = deck::parse(input)?;
    let Some(data) = deck::read_evidence(&deck)? else { return Ok(vec![]) };
    let Some(slide) = deck.slides.iter().find(|s| s.id == slide_id) else { return Ok(vec![]) };
    let Some(item) = slide.items.iter().find(|i| i.id == item_id) else { return Ok(vec![]) };
    Ok(data.for_item(slide, item).into_iter().map(|s| {
        let src = &s.source;
        let page = src.page.map_or_else(|| "ページ不明".into(), |p| format!("p. {p}"));
        format!("{} · {} · {}", src.title, src.location, page)
    }).collect())
}
```

- `Evidence` の公開フィールドは `id`、`title`、`terms: Vec<study::Term>`。`sections() -> &[study::Section]` は補足を含む元の教材順。`section(&str) -> Option<&study::Section>` と `figure(&str) -> Option<&deck::EvidenceFigure>` は節 ID で引く。図は検証済みの `src`、`rights`、`permitted` を持つ。
- `for_item(&deck::Slide, &deck::Item) -> Vec<&study::Section>` に同じ原稿のページと項目を渡す。項目指定がなければ `slide.study.section` に一致する収録節を返す。該当なしは空。埋め込みがない場合も従来の `slide.study.page`、`pdf_page`、出典やリンクはそのまま利用できる。項目を同じ原稿内でコピーすると参照順も維持される。
- `study::Section` の `chapter`、`title`、`lecture`、`figure` と `source` の出典名・位置・ページ・URL・利用条件を原文どおり扱う。`permits_excerpts()` が偽なら原文・引用・対訳・注記は「収録許可なし」。真でも `source.original`、`source.quote`、`translation`、`notes` の空欄は「未収録」と区別する。図がなければ「図版未添付」、未確認の内容は未確認のまま示す。
- 表示は読書用に限り、検証済みの文字列をプレーンテキストとして扱う。生の `extra` を描画しない。URL は HTTP(S) の出典情報として扱い、自動取得やローカルファイルの解決は行わない。発表画面には 3 キーの内容を載せない。

### 制限と書き出し

教材は空白を詰めた JSON で 1 MiB、各文字列は 256 KiB、教材・節の ID は 256 バイト、URL は 8,192 バイトまで。図版の利用条件は 4,096 バイトまで。図は 1 点 8 MiB・各辺 8,192 px・800 万画素、参照図全体で 20 MiB・2,400 万画素まで。書き出しと同じ復号器で画素を検査する。Base64 も含めた正本全体に通常の 32 MiB などの上限が適用される。

PDF・PPTX にはこの 3 キーを出力しない。元の紙面や出典、PPTX の発表メモにあらかじめ書かれた内容は従来どおり出力される。**編集用 JSON と Beamer 末尾の復元用コメントには参照内容と元の図のバイト列が残る。** 参照図だけを組版用の別ファイルに書き出すことはない。
