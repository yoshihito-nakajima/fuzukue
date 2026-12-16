use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;

const TIDE: &str = include_str!("../../tests/fixtures/tide.slides.json");
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const COLUMNS_TEX: &str = include_str!("../../examples/beamer-columns/tide.tex");
const DENSE_PNG: &[u8] = include_bytes!("../../examples/beamer-columns/tide-bars.png");

#[test]
fn deck_beamer_columns_keep_editable_geometry_and_order() -> Result<()> {
    let load = || {
        from_beamer_with_resolver(COLUMNS_TEX, |path| {
            assert_eq!(path, "tide-bars.png");
            Ok(Some(DENSE_PNG.to_vec()))
        })
    };
    let deck = load()?;
    assert_eq!(deck, load()?);
    let slide = &deck.slides[0];
    assert_eq!(slide.title, "東と西の潮位を比べる");
    let items = &slide.items;
    assert_eq!(items[0].id, "heading");
    let [intro, plot, lead, math, end, heading, one, two, three, outro] = &items[1..] else {
        panic!("{items:?}");
    };
    assert_eq!(plot.kind, "image");
    assert_eq!(assets::decode(&plot.src)?.1, DENSE_PNG);
    assert!((plot.w / plot.h - 620. / 640.).abs() < 1e-9);
    assert_eq!(math.text, "h_1-h_2");
    assert_inline(&[lead.clone(), math.clone(), end.clone()]);
    assert!(heading.bold);
    assert_eq!(
        (one.y > heading.y, one.x, plot.y),
        (true, heading.x, heading.y)
    );
    assert_eq!(three.text, "3. 同じ単位で差を求める。");
    assert!(intro.y + intro.h <= plot.y);
    for item in [plot, lead, math, end] {
        assert!(item.x + item.w + 23. <= heading.x);
        assert!(item.y + item.h <= outro.y);
    }
    for item in [heading, one, two, three] {
        assert!(item.x + item.w <= WIDTH - 32.);
        assert!(item.y + item.h <= outro.y);
    }
    assert_eq!(outro.text, "図と数値は架空の例。");
    assert!(outro.y + outro.h <= HEIGHT);
    assert_eq!(from_beamer(&to_beamer_with_assets(&deck)?.tex)?, deck);
    Ok(())
}

#[test]
fn deck_beamer_columns_accept_command_ends_and_warn_on_unsupported_layouts() -> Result<()> {
    let command = r"\frame{\columns[totalwidth=.9\textwidth,b]\column{0.35\linewidth}左\endcolumn\column{.65\textwidth}右\endcolumns}";
    let deck = from_beamer(command)?;
    let [left, right] = &deck.slides[0].items[..] else {
        panic!("expected two columns")
    };
    assert_eq!((&*left.text, &*right.text), ("左", "右"));
    assert_eq!(left.y, right.y);
    assert!(left.x > 32. && right.x > WIDTH / 3.);

    for parts in [
        r"\column{.6\linewidth}左\includegraphics{x.png}\column{.6\textwidth}右",
        r"\begin{column}{3cm}左\includegraphics{x.png}\end{column}\column{.5\textwidth}右",
        r"\column{.5\textwidth}左\includegraphics{x.png}",
        r"\column{.3\linewidth}左\includegraphics{x.png}\column{.3\linewidth}中\column{.3\linewidth}右",
        r"\column{.5\linewidth}\begin{columns}\column{.2\linewidth}内\includegraphics{x.png}\end{columns}\column{.5\linewidth}右",
    ] {
        let input = format!(r"\frame{{前\begin{{columns}}{parts}\end{{columns}}後}}");
        let deck =
            from_beamer_with_resolver(&input, |_| panic!("unsupported layout resolved an asset"))?;
        let [before, raw, after] = &deck.slides[0].items[..] else {
            panic!("expected raw block")
        };
        assert_eq!(raw.kind, "raw");
        assert!(
            raw.text.contains(parts) && raw.extra["warning"].as_str().unwrap().contains("段組み")
        );
        assert!(before.y + before.h <= raw.y && raw.y + raw.h <= after.y);
    }
    for malformed in [
        r"\begin{columns}\column{.5\textwidth}左",
        r"\begin{columns}\begin{column}{.5\textwidth}左\end{columns}",
        r"\begin{columns}\column\end{columns}",
        r"\begin{columns}\column{.5\linewidth}左\end{column}\end{columns}",
    ] {
        assert!(
            from_beamer(&format!(r"\frame{{{malformed}}}")).is_err(),
            "{malformed}"
        );
    }
    Ok(())
}

#[test]
fn deck_beamer_sidecar_normalizes_png_without_changing_snapshot() -> Result<()> {
    assert!(DENSE_PNG.windows(4).any(|s| s == b"pHYs"));
    let deck = from_beamer_with_resolver(COLUMNS_TEX, |_| Ok(Some(DENSE_PNG.to_vec())))?;
    let bundle = to_beamer_with_assets(&deck)?;
    let (name, sidecar) = bundle.assets.first_key_value().unwrap();
    let density = DENSE_PNG.windows(4).position(|s| s == b"pHYs").unwrap() - 4;
    assert_eq!(
        sidecar,
        &[&DENSE_PNG[..density], &DENSE_PNG[density + 21..]].concat()
    );
    assert!(bundle
        .tex
        .contains(r"\includegraphics[bb=0 0 620 640,width="));
    assert!(bundle.tex.contains(name));
    assert_eq!(from_beamer(&bundle.tex)?, deck);
    Ok(())
}

#[test]
fn deck_beamer_columns_export_pdf_and_editable_pptx() -> Result<()> {
    let deck = from_beamer_with_resolver(COLUMNS_TEX, |_| Ok(Some(DENSE_PNG.to_vec())))?;
    let json = to_json(&deck)?;
    let pdf = crate::deck_export::pdf(&json)?;
    let doc = String::from_utf8_lossy(&pdf);
    assert!(doc.starts_with("%PDF-1.7") && doc.ends_with("%%EOF\n"));
    assert!(doc.contains("/Type /Pages /Count 1"));
    assert!(doc.contains("/Subtype /Image /Width 620 /Height 640"));
    assert!(doc.contains("/Im2 Do"));
    let xref: usize = doc.lines().rev().nth(1).unwrap().parse()?;
    assert!(pdf[xref..].starts_with(b"xref\n"));
    let japanese: String = "同じ単位で差を求める。"
        .encode_utf16()
        .map(|ch| format!("{ch:04X}"))
        .collect();
    assert!(doc.contains(&format!("<{japanese}> Tj")));

    let pptx = crate::deck_export::pptx(&json)?;
    assert!(pptx.starts_with(b"PK\x03\x04"));
    // The PPTX writer re-encodes the pixels. Check the stored media entry's
    // PNG header and dimensions, independent of encoding or density chunks.
    let media = [b"ppt/media/image1.png".as_slice(), &DENSE_PNG[..24]].concat();
    assert!(pptx.windows(media.len()).any(|entry| entry == media));
    let pptx = String::from_utf8_lossy(&pptx);
    assert!(pptx.contains("ppt/slides/slide1.xml") && pptx.contains("ppt/media/image1.png"));
    assert!(pptx.contains("<p:pic>") && pptx.contains("<p:txBody>"));
    assert!(pptx.contains("<a:t>3. 同じ単位で差を求める。</a:t>"));
    assert!(pptx.contains("baseline=\"-27000\""));
    Ok(())
}

#[test]
fn deck_beamer_multiline_japanese_uses_fixed_leading_and_fits_complete_box() -> Result<()> {
    let mut deck = Deck::new("日本語");
    let mut slide = Slide::new("s1", "");
    let mut text = Item::new("text", "text", [20., 20., 432., 57.08]);
    text.font_size = 15.3;
    text.text = "一行目の説明\n二行目の説明\n三行目の説明".into();
    slide.items.push(text);
    deck.slides.push(slide);
    let tex = to_beamer(&deck)?;
    let (body, _) = tex.split_once("% fuzukue-slides-v1 ").unwrap();
    assert_eq!(body.matches(r"\break%").count(), 2);
    assert!(body.contains(r"\baselineskip=8.707pt"));
    assert!(body.contains(r"\hsize=72.00000mm"));
    assert!(body.contains(r"\dimexpr\ht\FuzukueTextBox+\dp\FuzukueTextBox\relax>9.51333mm"));
    assert!(body.contains(r"\resizebox*{!}{9.51333mm}"));
    assert!(body.contains(r"三行目の説明\par"));
    assert!(!body.contains(r"\strut\newline"));
    assert_eq!(from_beamer(&tex)?, deck);
    Ok(())
}

#[test]
fn deck_fixture_json_and_beamer_roundtrip() -> Result<()> {
    let mut deck = parse(TIDE)?;
    deck.slides[0].items[0].text = "変更 50% # & { } $ _ ~".into();
    deck.slides[0]
        .extra
        .insert("future".into(), json!({"data":[1,2,3]}));
    deck.slides[0].items[0]
        .extra
        .insert("custom".into(), json!(true));
    assert_eq!(parse(&to_json(&deck)?)?, deck);
    let tex = to_beamer(&deck)?;
    assert!(tex.contains("uplatex") && tex.contains("dvipdfmx") && tex.contains(r"変更 50\%"));
    assert!(tex.contains(r"\note{同じ") && tex.contains(r"\href{https://example.org/tide}"));
    assert_eq!(from_beamer(&tex)?, deck);
    assert!(from_beamer(&tex.replace("変更", "手動")).is_err());
    Ok(())
}

#[test]
fn deck_beamer_escapes_ot1_symbols_only_in_text() -> Result<()> {
    let deck = from_beamer(
        r"\frame{\href{https://example.org/?q=a|b\&n=3}{A \& B < 3 | C > 1} $x<|y|>z$}",
    )?;
    let tex = to_beamer(&deck)?;
    assert!(tex.contains(r"\href{https://example.org/?q=a|b\&n=3}"));
    assert!(tex.contains(r"A \& B \textless{} 3 \textbar{} C \textgreater{} 1"));
    assert!(tex.contains(r"\(x<|y|>z\)"));
    Ok(())
}

#[test]
fn deck_harness_provenance_stays_with_text() -> Result<()> {
    let input = r"\documentclass[dvipdfmx,uplatex,notheorems,aspectratio=169]{beamer}
\usepackage{bxdpx-beamer,pxjahyper,mathtools}
\title{架空の表}
\begin{document}
\frame{\titlepage}
\section{第1講}
\begin{frame}[fragile]{比較}
% slide-id: a; revision: aaa; card: /Users/private/card.md
% source: /Users/private/paper.tex:3-9
普通の本文
% slide-id: b; revision: bbb; card: C:\private\memo.md
% source: paper.tex:12-14
\textbf{二つ目}
\note{発表メモ}
\note{補足}
\end{frame}
\end{document}";
    let d = from_beamer(input)?;
    assert_eq!(d.slides.len(), 2);
    assert_eq!(d.slides[0].items[0].text, "架空の表");
    let s = &d.slides[1];
    assert_eq!(s.title, "比較");
    assert_eq!(s.notes, "発表メモ\n補足");
    assert_eq!(s.extra["section"], "第1講");
    assert_eq!(s.items[1].text, "普通の本文");
    assert_eq!(s.items[1].source, "a; revision: aaa · paper.tex:3-9");
    assert!(s.items[2].bold);
    assert_eq!(s.items[2].source, "b; revision: bbb · paper.tex:12-14");
    assert!(!to_json(&d)?.contains("private"));
    assert_eq!(from_beamer(&to_beamer(&d)?)?, d);
    Ok(())
}

#[test]
fn deck_beamer_lists_math_and_inert_unknowns() -> Result<()> {
    let d = from_beamer(
        r"\newcommand{\demo}[1]{#1}
\begin{frame}\frametitle{結果}
\begin{enumerate}\item \textbf{重要}\item 次\end{enumerate}
\href{https://example.org/a}{参照}
$a^2$ \[\frac{1}{2}\]
\begin{tikzpicture}\draw (1,2);\end{tikzpicture}
\demo{記録}
\input{unsafe}
\end{frame}",
    )?;
    let items = &d.slides[0].items;
    assert!(items.iter().any(|i| i.text == "1. 重要" && i.bold));
    assert!(items.iter().any(|i| i.text == "2. 次"));
    assert!(items.iter().any(|i| i.link == "https://example.org/a"));
    assert_eq!(items.iter().filter(|i| i.kind == "math").count(), 2);
    for term in ["newcommand", "tikzpicture", "demo{記録}", "input"] {
        assert!(items
            .iter()
            .any(|i| i.kind == "raw" && i.text.contains(term) && i.extra.contains_key("warning")));
    }
    let tex = to_beamer(&d)?;
    assert!(tex.contains("未変換") && tex.contains(r"\frac{1}{2}"));
    assert!(!tex.contains(r"\input") && !tex.contains(r"\demo"));
    assert_eq!(from_beamer(&tex)?, d);
    Ok(())
}

fn assert_inline(items: &[Item]) {
    for pair in items.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        assert_eq!((a.y, a.h, a.font_size), (b.y, b.h, b.font_size));
        let gap = b.x - (a.x + a.w);
        assert!((0.0..=a.font_size * 0.5).contains(&gap));
        assert!(b.x + b.w <= WIDTH - 32.);
    }
}

#[test]
fn deck_beamer_tide_sentences_share_a_baseline() -> Result<()> {
    let deck = from_beamer(
        r"\begin{frame}[fragile]{潮位を比べる}
% source: tide.tex:2-5
\begin{itemize}\item 東の観測点と西の観測点を比べる。\item \textbf{基準の時刻}をそろえる。\end{itemize}
\end{frame}
\begin{frame}観測値の差を $\Delta h=h_1-h_2$ とおく。\end{frame}
\note{比較のメモ}",
    )?;
    assert_eq!(deck.slides.len(), 2);
    let list = &deck.slides[0].items;
    assert_eq!(list.len(), 4);
    assert_eq!(list[0].text, "潮位を比べる");
    assert_eq!(list[1].text, "・東の観測点と西の観測点を比べる。");
    assert_eq!(list[2].text, "・基準の時刻");
    assert_eq!(list[3].text, "をそろえる。");
    assert!(list[2].bold && !list[3].bold);
    assert_eq!(list[2].extra["format"], "textbf");
    assert!(list[1..].iter().all(|i| i.source == "tide.tex:2-5"));
    assert_eq!(list[1].x, list[2].x);
    assert!(list[1].y + list[1].h <= list[2].y);
    assert_inline(&list[2..]);
    let runs = &deck.slides[1].items;
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[1].kind, "math");
    assert_eq!(runs[1].text, r"\Delta h=h_1-h_2");
    assert_inline(runs);
    assert!(runs[1].w < 8. * runs[1].font_size);
    assert!(runs.windows(2).all(|p| p[1].x > p[0].x + p[0].w));
    assert_eq!(deck.slides[1].notes, "比較のメモ");
    let tex = to_beamer(&deck)?;
    assert!(tex.contains(r"\(\Delta h=h_1-h_2\)"));
    assert!(!tex.contains("未変換"));
    assert_eq!(from_beamer(&tex)?, deck);
    Ok(())
}

#[test]
fn deck_beamer_inline_attributes_and_block_boundaries() -> Result<()> {
    let deck = from_beamer(
        r"\frame{\begin{enumerate}\item $x$と\textbf{値}\href{https://example.org/t?a=1\&b=2}{一覧}を
見る。\item 次\(y\)\end{enumerate}本文\\改行\par 段落\[z\]続き$$w$$末尾\unknown{x}後}",
    )?;
    let items = &deck.slides[0].items;
    assert_eq!(items[0].text, "1.");
    assert_eq!(items[1].kind, "math");
    assert!(items[3].bold);
    assert_eq!(items[4].link, "https://example.org/t?a=1&b=2");
    assert_eq!(items[6].text, "見る。");
    assert_inline(&items[..7]);
    assert_eq!(items[7].text, "2. 次");
    assert!(items[7].y > items[6].y);
    assert_inline(&items[7..9]);
    assert!(items[8..].windows(2).all(|p| p[1].y > p[0].y));
    let tex = to_beamer(&deck)?;
    assert!(tex.contains(r"\href{https://example.org/t?a=1\&b=2}{一覧}"));
    assert!(tex.contains("未変換") && !tex.contains(r"\unknown"));
    assert_eq!(from_beamer(&tex)?, deck);
    Ok(())
}

#[test]
fn deck_beamer_wraps_between_runs_and_respects_paragraphs() -> Result<()> {
    let input = format!(
        "\\frame{{{}\\textbf{{折り返し}}後半\n\n次}}",
        "波".repeat(43)
    );
    let deck = from_beamer(&input)?;
    let items = &deck.slides[0].items;
    assert!(items[1].y > items[0].y);
    assert_inline(&items[1..3]);
    assert!(items[3].y > items[2].y);
    Ok(())
}

#[test]
fn deck_beamer_greek_is_an_exact_allowlist() -> Result<()> {
    let deck = from_beamer(
        r"\frame{$\Gamma\Delta\Theta\Lambda\Xi\Pi\Sigma\Upsilon\Phi\Psi\Omega$
$\epsilon\varepsilon\zeta\eta\vartheta\iota\kappa\nu\xi\varpi\rho\varrho\varsigma\tau\upsilon\phi\varphi\chi\psi\omega$
$\Deltainput{bad}$ $\Delta\input{bad}$}",
    )?;
    let tex = to_beamer(&deck)?;
    assert_eq!(tex.matches("未変換").count(), 2);
    assert!(tex.contains(r"\Gamma\Delta") && tex.contains(r"\psi\omega"));
    assert!(!tex.contains(r"\Deltainput") && !tex.contains(r"\input"));
    Ok(())
}

#[test]
fn deck_resolver_crop_and_sidecars() -> Result<()> {
    let input = r"\begin{frame}\includegraphics[width=.5\linewidth]{fig/a.png}
\includegraphics{../bad.png}\includegraphics{/private/path.png}
\includegraphics{https://example.org/x.png}\end{frame}";
    let unresolved = from_beamer(input)?;
    assert!(unresolved.slides[0].items[0].src.is_empty());
    assert!(!to_json(&unresolved)?.contains("private"));
    let mut d = from_beamer_with_resolver(input, |path| {
        assert_eq!(path, "fig/a.png");
        Ok(Some(STANDARD.decode(PNG)?))
    })?;
    let i = &mut d.slides[0].items[0];
    assert!(i.src.starts_with("data:image/png;base64,"));
    i.crop = Some([0.1, 0.2, 0., 0.]);
    i.rotate = 15.;
    let bundle = to_beamer_with_assets(&d)?;
    assert_eq!(bundle.assets.len(), 1);
    let (file, bytes) = bundle.assets.first_key_value().unwrap();
    assert_eq!(*bytes, STANDARD.decode(PNG)?);
    assert!(
        !file.contains('/')
            && bundle.tex.contains(file)
            && bundle.tex.contains(r"\includegraphics[bb=0 0 1 1,width=")
    );
    assert_eq!(from_beamer(&bundle.tex)?, d);
    assert!(to_beamer(&d)?.contains("画像未添付"));
    assert!(from_beamer_with_resolver(input, |_| Ok(Some(b"not an image".to_vec()))).is_err());
    Ok(())
}

#[test]
fn deck_edits_atomic_and_reversible() -> Result<()> {
    let mut e = Editor::new(Deck::new("編集"))?;
    for id in ["one", "two"] {
        e.add_slide(Slide::new(id, id))?;
    }
    e.reorder_slide("two", 0)?;
    e.remove_slide("one")?;
    let ids = ["x", "y"];
    e.add_item("two", Item::new("x", "image", [20., 10., 20., 40.]))?;
    e.add_item("two", Item::new("y", "text", [50., 30., 40., 30.]))?;
    e.move_items("two", &ids, 10., 10.)?;
    e.scale_items("two", &ids, 2., 2.)?;
    e.align_items("two", &ids, Alignment::Top)?;
    e.group_items("two", &ids, "pair")?;
    e.reorder_item("two", "y", 0)?;
    let item = &e.deck().slides[0].items[0];
    assert_eq!((item.x, item.y, item.w, item.h), (90., 20., 80., 60.));
    assert_eq!(item.group, "pair");
    e.crop("two", "x", Some([0.1; 4]))?;
    let saved = e.deck().clone();
    assert!(e.move_items("two", &["x", "absent"], 0., 10.).is_err());
    assert!(e.crop("two", "x", Some([0.5; 4])).is_err());
    assert!(e.scale_items("two", &ids, f64::NAN, 2.).is_err());
    assert!(e.add_slide(Slide::new("two", "duplicate")).is_err());
    assert_eq!(e.deck(), &saved);
    e.remove_item("two", "y")?;
    assert!(e.undo()?);
    assert_eq!(e.deck(), &saved);
    assert!(e.redo()?);
    assert_eq!(e.deck().slides[0].items.len(), 1);
    assert!(e.undo()?);
    e.group_items("two", &ids, "")?;
    assert!(!e.redo()?);
    Ok(())
}

#[test]
fn deck_rejects_invalid_inputs_and_resource_abuse() -> Result<()> {
    let mut value = json!({"version":1,"title":"test","slides":[{"id":"s","items":[{"id":"i","kind":"image","x":0,"y":0,"w":1,"h":1}]}]});
    assert_eq!(parse(&value.to_string())?.slides[0].items[0].font_size, 20.);
    for (field, bad) in [
        ("id", json!("")),
        ("kind", json!("script")),
        ("x", json!(1e50)),
        ("h", json!(-1)),
        ("color", json!("red")),
        ("fill", json!("#abc")),
        ("link", json!("javascript:evil")),
        ("link", json!("file:///local")),
        ("crop", json!([0, 0, 1, 0])),
        ("src", json!("data:image/png;base64,AAAA")),
        ("src", json!(format!("data:image/jpeg;base64,{PNG}"))),
        ("src", json!("/file.png")),
    ] {
        let mut invalid = value.clone();
        invalid["slides"][0]["items"][0][field] = bad;
        assert!(parse(&invalid.to_string()).is_err(), "{field}");
    }
    value["version"] = json!(2);
    assert!(parse(&value.to_string()).is_err());
    assert!(from_beamer(r"\begin{frame}unfinished").is_err());
    assert!(from_beamer(&format!(r"\frame{{{}}}", r"\item a ".repeat(1025))).is_err());
    assert!(parse(&" ".repeat(MAX_JSON + 1)).is_err());
    assert!(parse(&"[".repeat(33)).is_err());
    assert!(from_beamer(&format!(r"\frame{{\textbf{{{}}}}}", "{".repeat(65))).is_err());
    Ok(())
}

#[test]
fn deck_study_permissions_pagination_and_sources() -> Result<()> {
    let lecture = "架空の測定。".repeat(220);
    let input = format!(
        "\x60\x60\x60fuzukue-study\n{}\n\x60\x60\x60",
        json!({
            "version":1,"id":"a","title":"記録","sections":[{"id":"s","chapter":"第一講","title":"比較","lecture":lecture,
            "figure":"図1 A","notes":"非公開注","translation":"非公開訳","source":{"title":"合成記録","rights":"閲覧のみ","location":"表1","page":3,"url":"https://example.org","original":"非公開原文","quote":"非公開引用"}}]
        })
    );
    let d = from_study(&input)?;
    assert!(d.slides.len() > 1);
    let mut body = String::new();
    for slide in &d.slides {
        assert!(slide.extra.contains_key("warning"));
        assert!(slide.items.iter().any(|i| i.link == "https://example.org"));
        assert!(slide
            .items
            .iter()
            .any(|i| i.text == "図1 A" && i.source.contains("p. 3")));
        body.push_str(
            &slide
                .items
                .iter()
                .find(|i| i.id == "explanation")
                .unwrap()
                .text,
        );
    }
    assert_eq!(body, lecture);
    assert!(!to_json(&d)?.contains("非公開"));
    let allowed = from_study(&input.replace("閲覧のみ", "原文・訳文の収録可（架空教材）"))?;
    assert_eq!(allowed.slides[0].notes, "非公開注");
    assert_eq!(
        allowed.slides[0].extra["excerpts"]["translation"],
        "非公開訳"
    );
    assert_eq!(from_beamer(&to_beamer(&allowed)?)?, allowed);
    assert!(from_study(&input.replace("表1", "<b>表1</b>")).is_err());
    assert!(from_study(&input.replace("https:", "file:")).is_err());
    Ok(())
}

#[test]
fn deck_post_frame_notes_raw_paths_and_math_safety() -> Result<()> {
    let d = from_beamer(
        r"\frame{本文\note{先頭}
\input{/Users/hidden/document.tex}
\begin{tikzpicture}\includegraphics{C:\hidden\secret.png}\end{tikzpicture}
$\write18{bad}$ $^^5cinput{bad}$}
\note[item]{追記}
\frame{次}",
    )?;
    assert_eq!(d.slides[0].notes, "先頭\n追記");
    assert!(d.slides[1].notes.is_empty());
    assert!(!to_json(&d)?.contains("hidden"));
    let tex = to_beamer(&d)?;
    assert!(tex.contains("外部パス省略"));
    assert!(!tex.contains("^^") && !tex.contains(r"\write") && !tex.contains(r"\input"));
    assert_eq!(from_beamer(&tex)?, d);
    Ok(())
}

#[test]
fn deck_image_bounds_and_jpeg_deduplication() -> Result<()> {
    let mut png = STANDARD.decode(PNG)?;
    png[16..20].copy_from_slice(&8193u32.to_be_bytes());
    assert!(assets::embed(&png).is_err());
    assert!(assets::embed(&png[..28]).is_err());
    assert!(assets::embed(&vec![0; MAX_IMAGE + 1]).is_err());
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode(
        &[0, 128, 255].repeat(6),
        3,
        2,
        image::ExtendedColorType::Rgb8,
    )?;
    let deck = from_beamer_with_resolver(
        r"\frame{\includegraphics{a.jpg}\includegraphics{b.jpeg}}",
        |_| Ok(Some(jpeg.clone())),
    )?;
    let bundle = to_beamer_with_assets(&deck)?;
    assert_eq!(bundle.assets.len(), 1);
    assert!(bundle.assets.keys().next().unwrap().ends_with(".jpg"));
    assert_eq!(
        bundle
            .tex
            .matches(r"\includegraphics[bb=0 0 3 2,width=")
            .count(),
        2
    );
    assert_eq!(from_beamer(&bundle.tex)?, deck);
    Ok(())
}

#[test]
fn deck_long_source_fits_or_reports_a_limit() -> Result<()> {
    let sample = include_str!("../../tests/fixtures/tide.study.md");
    let title = "架空の青波観測所・実習記録";
    let long = "観測記録".repeat(21);
    let deck = from_study(&sample.replace(title, &long))?;
    let source = &deck.slides[0].items[0];
    assert_eq!(source.text, long);
    assert!(source.font_size < 18.);
    assert!(from_study(&sample.replace(title, &"観".repeat(600))).is_err());
    Ok(())
}

#[test]
fn deck_escaped_prose_and_division_survive_path_redaction() -> Result<()> {
    let deck = from_beamer(
        r"\begin{frame}
割合は 50\% \& A\_1。 % 補足
$x /y$ \(a /b\)
\input{/private/review.tex}
\end{frame}",
    )?;
    let items = &deck.slides[0].items;
    assert_eq!(items[0].text, "割合は 50% & A_1。");
    assert_eq!(items[1].text, "x /y");
    assert_eq!(items[2].text, "a /b");
    assert!(!to_json(&deck)?.contains("private"));
    Ok(())
}
