use super::{json, Case, Value, STANDARD};
use anyhow::Result;
use base64::Engine;
use fuzukue_reading::deck::{self, read_evidence, Editor};

const BASE: &str = include_str!("../../examples/references.slides.json");
const STUDY: &str = include_str!("../../examples/references.study.md");
const MAP: &str = include_str!("../../examples/references.json");
const IMAGE: &[u8] = include_bytes!("../../examples/beamer-columns/tide-bars.png");
const ENRICH: &[&str] = &[
    "enrich",
    "two.slides.json",
    "--study",
    "harbor.study.md",
    "--map",
    "map.json",
    "--out",
    "read.slides.json",
    "--images",
    ".",
];

fn setup() -> Case {
    let case = Case::new();
    case.write("two.slides.json", BASE);
    case.write("harbor.study.md", STUDY);
    case.write("map.json", MAP);
    case
}

fn without_images() -> Result<deck::Deck> {
    let mut map: Value = serde_json::from_str(MAP)?;
    map.as_object_mut().unwrap().remove("figures");
    deck::enrich(deck::parse(BASE)?, STUDY, &map.to_string(), |_| {
        panic!("unexpected read")
    })
}

#[test]
fn slides_enrich_two_pages_private_references_only() -> Result<()> {
    let case = setup();
    case.write("tide-bars.png", IMAGE);
    case.ok(ENRICH);
    case.reject(ENRICH); // no overwrite
    assert_eq!(case.bytes("two.slides.json"), BASE.as_bytes());
    assert!(case
        .ok(&["validate", "read.slides.json"])
        .contains("2 slides"));
    let saved = String::from_utf8(case.bytes("read.slides.json"))?;
    for private in [
        "除外する",
        "選択外",
        "log.pdf",
        "local.study.md",
        "tide-bars.png",
        "harbor.study.md",
    ] {
        assert!(!saved.contains(private), "{private}");
    }
    let deck = deck::parse(&saved)?;
    let data = read_evidence(&deck)?.unwrap();
    assert_eq!(data.id, "harbor");
    assert_eq!(data.title, "港の実習（架空）");
    assert_eq!(data.terms[0].aliases, ["datum"]);
    assert_eq!(data.terms[0].definition, "高さを測るときのゼロ。");
    assert_eq!(
        data.sections()
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["log", "chart", "method"]
    );
    assert!(data.section("other").is_none());
    assert_eq!(data.section("method").unwrap().source.page, None);
    let log = data.section("log").unwrap();
    assert!(!log.permits_excerpts());
    assert!(
        log.source.quote.is_empty()
            && log.source.original.is_empty()
            && log.notes.is_empty()
            && log.translation.is_empty()
    );
    assert!(data.figure("log").is_none());
    let chart = data.section("chart").unwrap();
    assert!(chart.permits_excerpts());
    assert_eq!(chart.source.page, Some(7));
    assert_eq!(chart.source.url, "https://example.org/harbor#fig2");
    assert_eq!(chart.source.location, "図 2・上段");
    assert_eq!(
        chart.lecture,
        "実測は一日分。翌日も同じ差になるというのは仮説。"
    );
    assert_eq!(chart.source.original, "Both stations used the same datum.");
    assert_eq!(chart.source.quote, "the same datum");
    assert_eq!(chart.translation, "両地点で同じ基準面を使った。");
    assert_eq!(chart.notes, "目盛りの値は不明。");
    let figure = data.figure("chart").unwrap();
    assert!(figure.permitted && figure.rights.contains("自作"));
    assert_eq!(
        figure.src,
        format!("data:image/png;base64,{}", STANDARD.encode(IMAGE))
    );
    let mut visible = deck.clone();
    let study = visible.extra.remove("evidence_study").unwrap();
    assert_eq!(study.as_object().unwrap().len(), 5);
    assert!(study["sections"][0]["source"].get("original").is_none());
    assert!(study["sections"][0].get("notes").is_none());
    assert_eq!(
        visible.extra.remove("evidence_figures").unwrap()["chart"]
            .as_object()
            .unwrap()
            .len(),
        3
    );
    for (slide, ids) in visible
        .slides
        .iter_mut()
        .zip([["log", "chart"], ["chart", "log"]])
    {
        assert_eq!(
            data.for_item(slide, &slide.items[1])
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(
            slide.items[1].extra.remove("evidence_sections"),
            Some(json!(ids))
        );
    }
    assert_eq!(visible, deck::parse(BASE)?);
    let first = &deck.slides[0];
    assert_eq!(data.for_item(first, &first.items[0])[0].id, "log");
    assert_eq!(first.extra["study"]["page"], 4);
    assert!(data
        .for_item(&deck.slides[1], &deck.slides[1].items[0])
        .is_empty());
    for ext in ["pdf", "pptx"] {
        let before = format!("before.{ext}");
        let after = format!("after.{ext}");
        case.ok(&["export", "two.slides.json", "--out", &before]);
        case.ok(&["export", "read.slides.json", "--out", &after]);
        assert!(
            case.bytes(&before) == case.bytes(&after),
            "private data changed {ext}"
        );
    }
    let bundle = deck::to_beamer_with_assets(&deck)?;
    assert!(bundle.assets.is_empty());
    assert_eq!(deck::from_beamer(&bundle.tex)?, deck);
    assert_eq!(
        bundle.tex.split_once("% fuzukue-slides-v1").unwrap().0,
        deck::to_beamer(&visible)?
            .split_once("% fuzukue-slides-v1")
            .unwrap()
            .0
    );
    case.write(
        "edit.json",
        r#"{"version":1,"edits":[{"slide":"compare","item":"point","text":"編集後"}]}"#,
    );
    case.ok(&[
        "edit",
        "read.slides.json",
        "--patch",
        "edit.json",
        "--out",
        "after.slides.json",
    ]);
    let mut expected = deck;
    expected.slides[0].items[1].text = "編集後".into();
    assert_eq!(
        deck::parse(&String::from_utf8(case.bytes("after.slides.json"))?)?,
        expected
    );
    Ok(())
}

#[test]
fn slides_enrich_paste_reorder_undo_and_legacy_fallback() -> Result<()> {
    let old = deck::parse(BASE)?;
    assert!(read_evidence(&old)?.is_none());
    let default = deck::from_study(STUDY)?;
    assert!(read_evidence(&default)?.is_none());
    assert_eq!(default.slides.len(), 4);
    let deck = without_images()?;
    assert!(!deck.extra.contains_key("evidence_figures"));
    let mut editor = Editor::new(deck)?;
    let mut copied = editor.deck().slides[1].items[1].clone();
    copied.id = "copy".into();
    editor.add_item("compare", copied.clone())?;
    assert!(editor.undo()?);
    assert!(editor.redo()?);
    editor.remove_slide("next")?;
    editor.reorder_item("compare", "copy", 0)?;
    let reopened = deck::parse(&deck::to_json(editor.deck())?)?;
    let slide = &reopened.slides[0];
    let data = read_evidence(&reopened)?.unwrap();
    assert_eq!(data.for_item(slide, &slide.items[0])[0].id, "chart");
    assert_eq!(data.for_item(slide, &slide.items[0])[1].id, "log");
    assert!(data.figure("chart").is_none());
    let mut unrelated = Editor::new(old)?;
    assert!(unrelated.add_item("compare", copied).is_err());
    assert_eq!(unrelated.deck(), &deck::parse(BASE)?);
    Ok(())
}

#[test]
fn slides_enrich_rejects_bad_map_before_requesting_images() -> Result<()> {
    let valid: Value = serde_json::from_str(MAP)?;
    let reject = |spec: &str| {
        let result = deck::enrich(deck::parse(BASE).unwrap(), STUDY, spec, |_| {
            panic!("read before validating map")
        });
        assert!(result.is_err(), "{spec}");
    };
    for (path, value) in [
        ("/version", json!(2)),
        ("/items", json!([valid["items"][0], valid["items"][0]])),
        ("/items/0/slide", json!("missing")),
        ("/items/1/item", json!("missing")),
        ("/items/0/sections", json!([])),
        ("/items/0/sections", json!(["log", "log"])),
        ("/items/0/sections", json!([""])),
        ("/items/0/sections", json!(["missing"])),
        ("/items/0/sections", json!(null)),
        ("/include", json!(["missing"])),
        ("/include", json!(["method", "method"])),
        (
            "/figures",
            json!([valid["figures"][0], valid["figures"][0]]),
        ),
        ("/figures/0/section", json!("other")),
        ("/figures/0/section", json!("log")),
        ("/figures/0/permitted", json!(false)),
        ("/figures/0/rights", json!(" ")),
        ("/figures/0/file", json!("https://example.org/x.png")),
        ("/figures/0/file", json!("../x.png")),
        ("/figures/0/file", json!("/private/x.png")),
    ] {
        let mut map = valid.clone();
        *map.pointer_mut(path).unwrap() = value;
        reject(&map.to_string());
    }
    reject(&MAP.replace(r#""version": 1"#, r#""version":1,"version":1"#));
    reject(&MAP.replace(r#""version": 1"#, r#""version":1,"secret":true"#));
    reject(&MAP.replace("tide-bars.png", r#"C:\\images\\bars.png"#));
    reject(&MAP.replace("使用可。", "<b>ok</b>"));
    reject(&" ".repeat(deck::MAX_EVIDENCE_SPEC + 1));
    assert!(deck::enrich(without_images()?, STUDY, MAP, |_| panic!(
        "already embedded"
    ))
    .is_err());
    Ok(())
}

#[test]
fn slides_enrich_no_implicit_file_access_or_partial_output() {
    let case = setup();
    case.reject(&ENRICH[..8]); // figures require an explicit directory
    case.reject(ENRICH); // missing
    case.write("tide-bars.png", b"not a PNG");
    case.reject(ENRICH);
    case.reject(&["validate", "two.slides.json", "--map", "map.json"]);
    case.reject(&[
        "enrich",
        "two.slides.json",
        "--study",
        "harbor.study.md",
        "--out",
        "read.slides.json",
    ]);
    #[cfg(unix)]
    {
        let dir = case.0.path();
        case.write("real.png", IMAGE);
        std::fs::remove_file(dir.join("tide-bars.png")).unwrap();
        std::os::unix::fs::symlink("real.png", dir.join("tide-bars.png")).unwrap();
        case.reject(ENRICH);
    }
    case.absent("read.slides.json");
    let mut map: Value = serde_json::from_str(MAP).unwrap();
    map.as_object_mut().unwrap().remove("figures");
    map.as_object_mut().unwrap().remove("include");
    case.write("map.json", map.to_string());
    case.ok(&ENRICH[..8]);
    let result = case.json("read.slides.json");
    assert!(result.get("evidence_figures").is_none());
    assert_eq!(
        result["evidence_study"]["sections"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn slides_evidence_revalidates_untrusted_extras_on_read_and_save() -> Result<()> {
    let valid = serde_json::to_value(without_images()?)?;
    let reject = |value: Value| {
        let raw: deck::Deck = serde_json::from_value(value.clone()).unwrap();
        assert!(read_evidence(&raw).is_err());
        assert!(deck::to_json(&raw).is_err());
        assert!(deck::parse(&value.to_string()).is_err());
    };
    let mut absent = valid.clone();
    absent.as_object_mut().unwrap().remove("evidence_study");
    reject(absent);
    for (path, value) in [
        ("/evidence_study", json!(STUDY)),
        ("/evidence_study/version", json!(2)),
        (
            "/evidence_study/terms/0/definition",
            json!("<script>alert(1)</script>"),
        ),
        ("/evidence_study/sections/0/id", json!("chart")),
        ("/evidence_study/sections/0/source/page", json!(0)),
        (
            "/evidence_study/sections/1/source/url",
            json!("file:///tmp/book.pdf"),
        ),
        (
            "/evidence_study/sections/1/source/url",
            json!("javascript:alert(1)"),
        ),
        (
            "/evidence_study/sections/1/source/location",
            json!(r"C:\private\source.pdf"),
        ),
        (
            "/evidence_study/sections/1/figure",
            json!("/home/local/fig.png"),
        ),
        (
            "/evidence_study/sections/1/lecture",
            json!("bad\u{1}control"),
        ),
        (
            "/evidence_study/sections/1/lecture",
            json!("x".repeat(deck::MAX_TEXT + 1)),
        ),
        ("/slides/0/items/1/evidence_sections", json!([])),
        ("/slides/0/items/1/evidence_sections", json!(["log", "log"])),
        (
            "/slides/0/items/1/evidence_sections",
            json!(["log", "other"]),
        ),
        ("/slides/0/items/1/evidence_sections", json!("chart")),
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(path).unwrap() = value;
        reject(changed);
    }
    for key in ["original", "quote", "pdf", "notes", "translation"] {
        let mut changed = valid.clone();
        let s = &mut changed["evidence_study"]["sections"][0];
        if matches!(key, "notes" | "translation") {
            s[key] = json!("forbidden");
        } else {
            s["source"][key] = json!("private.pdf");
        }
        reject(changed);
    }
    let mut related = valid.clone();
    related["evidence_study"]["related"] = json!([{"title":"local","path":"private.study.md"}]);
    reject(related);
    let text = valid.to_string();
    for (key, replacement) in [
        (
            r#""evidence_sections":"#,
            r#""evidence_sections":[],"evidence_sections":"#,
        ),
        (r#""rights":"#, r#""righ\u0074s":"閲覧のみ","rights":"#),
        (
            r#""evidence_study":"#,
            r#""evidence_study":null,"evidence_study":"#,
        ),
    ] {
        let duplicate = text.replacen(key, replacement, 1);
        assert!(deck::parse(&duplicate).is_err());
    }
    Ok(())
}

#[test]
fn slides_evidence_images_need_both_permissions_and_valid_bounded_pixels() -> Result<()> {
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode(
        &[12, 34, 56],
        1,
        1,
        image::ExtendedColorType::Rgb8,
    )?;
    let map = MAP.replace("tide-bars.png", "plot.jpg");
    let mut deck = deck::enrich(deck::parse(BASE)?, STUDY, &map, |name| {
        assert_eq!(name, "plot.jpg");
        Ok(jpeg.clone())
    })?;
    let valid = deck.extra["evidence_figures"]["chart"].clone();
    assert!(valid["src"]
        .as_str()
        .unwrap()
        .starts_with("data:image/jpeg;base64,"));
    let mut corrupt = IMAGE.to_vec();
    corrupt[29] ^= 1; // invalid IHDR CRC despite intact framing
    for invalid in [
        json!({"missing":valid}),
        json!({"log":valid}),
        json!({"chart":{"src":valid["src"],"rights":"ok","permitted":false}}),
        json!({"chart":{"src":valid["src"],"rights":"","permitted":true}}),
        json!({"chart":{"src":valid["src"],"rights":"ok","permitted":true,"file":"path.png"}}),
        json!({"chart":{"src":valid["src"],"rights":"<img src=x>","permitted":true}}),
        json!({"chart":{"src":valid["src"],"rights":"ok"}}),
        json!([valid]),
    ] {
        deck.extra.insert("evidence_figures".into(), invalid);
        assert!(read_evidence(&deck).is_err());
    }
    for src in [
        "https://example.org/x.png".into(),
        "file:///x.jpg".into(),
        "private.png".into(),
        "data:image/svg+xml;base64,AAAA".into(),
        "data:image/png;base64,%%%".into(),
        format!("data:image/png;base64,{}", STANDARD.encode(&jpeg)),
        format!("data:image/png;base64,{}", STANDARD.encode(corrupt)),
        format!(
            "data:image/jpeg;base64,{}",
            STANDARD.encode(vec![0; deck::MAX_IMAGE + 1])
        ),
    ] {
        deck.extra.insert(
            "evidence_figures".into(),
            json!({"chart":{"src":src,"rights":"ok","permitted":true}}),
        );
        assert!(read_evidence(&deck).is_err());
    }
    Ok(())
}

#[test]
fn slides_evidence_editor_checks_changed_media_permissions_and_bindings() -> Result<()> {
    let original = deck::enrich(deck::parse(BASE)?, STUDY, MAP, |_| Ok(super::png()))?;
    let mut editor = Editor::new(original.clone())?;
    for path in ["permissions", "media", "binding"] {
        let result = editor.change(|draft| {
            match path {
                "permissions" => {
                    // The image now lacks source permission, even with no excerpts left.
                    let s = &mut draft.extra.get_mut("evidence_study").unwrap()["sections"][1];
                    s["source"]["rights"] = json!("未確認");
                    s["source"]["original"] = json!("");
                    s["source"]["quote"] = json!("");
                    s["notes"] = json!("");
                    s["translation"] = json!("");
                }
                "media" => {
                    draft.extra.get_mut("evidence_figures").unwrap()["chart"]["src"] =
                        json!("file:///secret");
                }
                _ => {
                    draft.slides[1].items[0]
                        .extra
                        .insert("evidence_sections".into(), json!(["absent"]));
                }
            }
            Ok(())
        });
        assert!(result.is_err(), "{path}");
        assert_eq!(editor.deck(), &original);
    }
    assert!(!editor.undo()?);
    Ok(())
}

#[test]
fn slides_evidence_study_size_paths_and_plain_text() -> Result<()> {
    let mut deck = without_images()?;
    let original = deck.extra["evidence_study"].clone();
    for path in [
        "../fig.png",
        "local/charts/fig.jpeg",
        r"\\host\book.pdf",
        "file:/tmp/a.png",
    ] {
        deck.extra.get_mut("evidence_study").unwrap()["sections"][1]["figure"] = json!(path);
        assert!(read_evidence(&deck).is_err(), "{path}");
    }
    let chart = &mut deck.extra.get_mut("evidence_study").unwrap()["sections"][1];
    chart["figure"] = json!("x /y < 2 & 4 > 3, 1 /2.5");
    chart["source"]["url"] = json!("https://example.org/view?resource=/chart.png");
    assert!(read_evidence(&deck)?.is_some());
    let mut oversized = original;
    oversized["terms"] = json!((0..5)
        .map(|i| json!({"term":format!("word{i}"),"definition":"a".repeat(deck::MAX_TEXT)}))
        .collect::<Vec<_>>());
    deck.extra.insert("evidence_study".into(), oversized);
    assert!(read_evidence(&deck).is_err());
    Ok(())
}
