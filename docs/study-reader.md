# Files で教材を読む

[架空の教材](examples/garden.study.md)を Files から文書タブに開くと、左に原文、右に講義が表示されます。「目次」で節を選び、右側で講義・訳文・注記を切り替えます。収録されていない訳文や注記のタブは表示されません。

- 段落をクリックすると、同期中は反対側の同じ番号の段落に移動します。対応する番号がなければ末尾に移動します。同期を切ると左右を別々に選べます。
- 「⇄」で入れ替え、比率のボタンで配分、「A」で文字サイズを変更できます。狭い画面では上下に並びます。
- 用語と別名には「?」が付きます。ポインターを重ねると定義が表示され、クリックすると固定できます。
- 節ごとのローカルメモと選択位置は端末のクライアント設定内の `study-reader/` に文書別に保存します。教材の内容を編集するには通常の「⟨/⟩」を使います。

## 形式と確認方法

UTF-8 の `*.study.md` に `fuzukue-study` のフェンスを 1 つだけ置き、中に v1 の JSON オブジェクトを書きます。段落の区切りは `\n\n` です。本文はプレーンテキストとして表示します。出典の URL は認証情報を含まない HTTP または HTTPS に限ります。`related` に `{"title":"次の講義","path":"next.study.md"}` の配列を指定すると目次から関連教材を開けます。PDF の表示は未対応です。

Linux では [画面撮影手順](headless.md) に従い、次のコマンドで横並びと縦並びを確認できます。

```sh
FUZUKUE_HARNESS_LANG=ja bash scripts/shot.sh --rich-document-reader-corpus docs/examples /tmp/study-reader
```

出力名は `garden.study-wide.png` と `garden.study-narrow.png` です。
