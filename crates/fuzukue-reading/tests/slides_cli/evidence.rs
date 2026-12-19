use super::{hex, png, Case};
use anyhow::Result;
use base64::{engine::general_purpose::STANDARD, Engine};
use fuzukue_reading::deck::{from_study, from_study_evidence, parse, to_json, HEIGHT, WIDTH};
use serde_json::{json, Value};

const DENSE_PNG: &[u8] = include_bytes!("../../examples/beamer-columns/tide-bars.png");
const STUDY: &str = include_str!("../../examples/evidence.study.md");
const EVIDENCE: &str = include_str!("../../examples/evidence.json");
const IMPORT_EVIDENCE: &[&str] = &[
    "import",
    "bay.study.md",
    "--evidence",
    "spec.json",
    "--out",
    "one.slides.json",
];

#[test]
fn study_evidence_cli_edit_and_export_one_slide() {
    let case = Case::new();
    case.write("bay.study.md", STUDY);
    case.write("spec.json", EVIDENCE);
    case.write("tide-bars.png", DENSE_PNG);
    let args = [IMPORT_EVIDENCE, &["--images", "."]].concat();
    case.ok(&args);
    let original = case.bytes("one.slides.json");
    case.reject(&args);
    assert_eq!(case.bytes("one.slides.json"), original);
    assert!(case
        .ok(&["validate", "one.slides.json"])
        .contains("1 slides"));
    let before = case.json("one.slides.json");
    let edit = [
        "edit",
        "one.slides.json",
        "--patch",
        "patch.json",
        "--out",
        "edit.slides.json",
    ];
    for id in ["locator", "source", "rights", "hypothesis"] {
        case.write(
            "patch.json",
            json!({"version":1,"edits":[{"slide":"bays:1","item":id,"text":"別の仮説"}]})
                .to_string(),
        );
        if id == "hypothesis" {
            case.ok(&edit);
        } else {
            case.reject(&edit);
            case.absent("edit.slides.json");
        }
    }
    let after = case.json("edit.slides.json");
    assert_eq!(before["slides"][0]["study"], after["slides"][0]["study"]);
    assert!(after.to_string().contains("東の棒のほうが高い。"));
    assert!(after.to_string().contains("別の仮説"));
    for file in ["one.pdf", "one.pptx"] {
        case.ok(&["export", "edit.slides.json", "--out", file]);
        let bytes = case.bytes(file);
        let output = String::from_utf8_lossy(&bytes);
        for url in ["https://example.org/bays", "https://example.org/method"] {
            assert!(output.contains(url));
        }
        if file.ends_with(".pdf") {
            assert!(output.contains("/Type /Pages /Count 1"));
            assert!(output.contains("/Subtype /Image"));
            assert!(output.contains(&hex("別の仮説")));
        } else {
            for token in [
                "<p:pic>",
                "ppt/media/image1.png",
                "name=\"text hypothesis\"",
                "別の仮説",
                "図 1",
            ] {
                assert!(output.contains(token), "{token}");
            }
            assert!(!output.contains("slide2.xml"));
        }
    }
    assert_eq!(case.bytes("bay.study.md"), STUDY.as_bytes());
    assert_eq!(case.bytes("spec.json"), EVIDENCE.as_bytes());
}

#[test]
fn study_evidence_cli_no_implicit_images_or_partial_output() {
    let case = Case::new();
    case.write("bay.study.md", STUDY);
    case.write("spec.json", EVIDENCE);
    assert!(case.run(IMPORT_EVIDENCE, false).contains("--images"));
    let args = [IMPORT_EVIDENCE, &["--images", "."]].concat();
    case.reject(&args); // missing image
    let mut corrupt = png();
    corrupt[29] ^= 1; // IHDR CRC: framed correctly, but not exportable
    case.write("tide-bars.png", corrupt);
    assert!(case.run(&args, false).contains("CRC"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("tide-bars.png", case.0.path().join("alias.png")).unwrap();
        case.write("spec.json", EVIDENCE.replace("tide-bars.png", "alias.png"));
        assert!(case.run(&args, false).contains("without links"));
    }
    case.write("tide-bars.png", png());
    case.write("spec.json", EVIDENCE.replace("\"bays\"", "\"logbook\""));
    assert!(case.run(&args, false).contains("permission"));
    for spec in [
        json!({"version":1,"purpose":"確認"}),
        json!({"version":1,"section":"absent","purpose":"確認"}),
        json!({"version":1,"section":"bays","purpose":"確認","explanation":"長".repeat(800)}),
        json!({"version":1,"section":"bays","purpose":"確認","context":[{"label":"不正","url":"https://example.org/%XX"}]}),
    ] {
        case.write("spec.json", spec.to_string());
        case.reject(IMPORT_EVIDENCE);
        case.absent("one.slides.json");
    }
    case.write(
        "spec.json",
        json!({"version":1,"section":"logbook","purpose":"確認","explanation":""}).to_string(),
    );
    case.reject(&["validate", "base.slides.json", "--evidence", "spec.json"]);
    assert!(case.ok(IMPORT_EVIDENCE).contains("slide warnings=1"));
    let output = case.json("one.slides.json");
    let slide = &output["slides"][0];
    assert_eq!(slide["study"]["pdf"], "logbook.pdf");
    assert_eq!(slide["study"]["page"], 2);
    assert!(slide["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["kind"] != "image"));
    let json = output.to_string();
    assert!(json.contains("図版未添付") && json.contains("見取図の右下 · p. 2"));
    assert!(!json.contains("非公開") && !json.contains("確認する。"));
    case.ok(&["import", "bay.study.md", "--out", "all.slides.json"]);
    assert_eq!(
        case.json("all.slides.json")["slides"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn deck_study_evidence_keeps_editable_fields_and_figure_geometry() -> Result<()> {
    let deck = from_study_evidence(STUDY, EVIDENCE, |name| {
        assert_eq!(name, "tide-bars.png");
        Ok(DENSE_PNG.to_vec())
    })?;
    let output = to_json(&deck)?;
    assert_eq!(parse(&output)?, deck);
    assert!(!output.contains("logbook"));
    assert_eq!(deck.slides.len(), 1);
    let slide = &deck.slides[0];
    assert_eq!(slide.id, "bays:1");
    assert_eq!(slide.extra["study"]["pdf"], "bays.pdf");
    let item = |id: &str| slide.items.iter().find(|i| i.id == id).unwrap();
    let figure = item("figure");
    assert_eq!(figure.extra["permitted"], true);
    assert_eq!(
        STANDARD.decode(figure.src.strip_prefix("data:image/png;base64,").unwrap())?,
        DENSE_PNG
    );
    assert!((figure.w / figure.h - 620. / 640.).abs() < 1e-9);
    assert!(figure.source.contains("資料 A・上段 · p. 3"));
    assert_eq!(item("locator").text, "図 1 · 資料 A・上段 · p. 3");
    assert!(item("rights")
        .text
        .contains(figure.extra["rights"].as_str().unwrap()));
    assert_eq!(item("title").text, slide.title);
    assert_eq!(item("source").link, "https://example.org/bays");
    assert_eq!(item("context-1").link, "https://example.org/method");
    for id in ["title", "source", "context-1", "purpose"] {
        assert!(item(id).y + item(id).h <= item("panel").y);
    }
    assert!(figure.y + figure.h <= item("locator").y);
    assert!(item("annotation").x + item("annotation").w < item("explanation").x);
    let spec: Value = serde_json::from_str(EVIDENCE)?;
    for id in ["observation", "hypothesis"] {
        assert_eq!(item(id).kind, "text");
        assert_eq!(spec[id], item(id).text);
        assert!(item(id).x > figure.x + figure.w);
    }
    for i in &slide.items {
        assert!(i.x >= 0. && i.y >= 0. && i.x + i.w <= WIDTH && i.y + i.h <= HEIGHT);
    }
    Ok(())
}

#[test]
fn deck_study_evidence_rejects_unapproved_reads_and_invalid_selections() -> Result<()> {
    let reject = |study: &str, spec: &str| {
        assert!(
            from_study_evidence(study, spec, |_| panic!("unexpected read")).is_err(),
            "{spec}"
        );
    };
    reject(&STUDY.replace("logbook.pdf", "../invalid.pdf"), EVIDENCE);
    reject(&STUDY.replace("\"logbook\"", "\"bays\""), EVIDENCE);
    for rights in [
        "閲覧のみ",
        "原文・訳文の収録可（）",
        "原文・訳文の収録可（例）。取消済み。",
    ] {
        reject(
            &STUDY.replace("架空の教材。転載・改変可。", rights),
            EVIDENCE,
        );
    }
    let original: Value = serde_json::from_str(EVIDENCE)?;
    for (key, value) in [
        ("version", json!(2)),
        ("section", json!("")),
        ("section", json!("BAYS")),
        ("section", json!(1)),
        ("purpose", json!("  ")),
        ("explanation", Value::Null),
        ("unknown", json!(true)),
        ("annotation", json!("<i>markup</i>")),
        ("context", json!([["label", "https://example.org"]])),
        (
            "context",
            json!([{"label":"other","url":"file:///private"}]),
        ),
        ("image", json!({"file":"plot.png","rights":"example"})),
        (
            "image",
            json!({"file":"plot.png","rights":"example","permitted":false}),
        ),
        (
            "image",
            json!({"file":"plot.png","rights":" ","permitted":true}),
        ),
    ] {
        let mut bad = original.clone();
        bad[key] = value;
        reject(STUDY, &bad.to_string());
    }
    for file in [
        "/x.png",
        "../x.png",
        ".x.png",
        "https://example.org/x.png",
        "x.svg",
    ] {
        reject(STUDY, &EVIDENCE.replace("tide-bars.png", file));
    }
    reject(STUDY, r#"{"version":1,"purpose":"compare"}"#);
    reject(
        STUDY,
        r#"{"version":1,"section":"bays","section":"logbook","purpose":"compare"}"#,
    );
    Ok(())
}

#[test]
fn deck_study_evidence_does_not_paginate_or_infer_claims() -> Result<()> {
    let sample = include_str!("../fixtures/tide.study.md");
    let mut spec = json!({"version":1,"section":"pier","purpose":"海面の変化を読む"});
    let convert = |input: &str, spec: &Value| {
        from_study_evidence(input, &spec.to_string(), |_| panic!("no image"))
    };
    let original = from_study(sample)?;
    let one = convert(sample, &spec)?;
    assert_eq!(one.slides.len(), 1);
    let slide = &one.slides[0];
    let item = |id: &str| slide.items.iter().find(|i| i.id == id).unwrap();
    assert!(slide.extra.contains_key("warning"));
    assert_eq!(item("figure").kind, "text");
    assert!(item("figure").text.contains("図版未添付"));
    assert!(slide.items.iter().all(|i| i.src.is_empty()));
    assert_eq!(
        item("explanation").text,
        original.slides[0]
            .items
            .iter()
            .find(|i| i.id == "explanation")
            .unwrap()
            .text
    );
    assert_eq!(item("observation").text, "＿＿＿＿＿＿");
    assert_eq!(item("hypothesis").text, "＿＿＿＿＿＿");
    let json = to_json(&one)?;
    for secret in [
        "at the same post",
        "実際の潮汐予測",
        "同じ杭で",
        "field.pdf",
    ] {
        assert!(!json.contains(secret));
    }

    let permitted = sample
        .replace(
            "教材用の架空データ。講義・図版は自由に再利用可。",
            "原文・訳文の収録可（自作）",
        )
        .replace("https://example.org/", "https://example.org/plot.png");
    let with_notes = convert(&permitted, &spec)?;
    let approved = &with_notes.slides[0];
    assert_eq!(approved.extra["excerpts"]["quote"], "at the same post");
    assert!(approved.notes.contains("実際の潮汐予測"));
    assert!(!approved.extra.contains_key("warning"));
    assert!(approved.items.iter().all(|i| i.kind != "image"));
    assert!(approved
        .items
        .iter()
        .any(|i| i.id == "source" && i.link.ends_with(".png")));

    let long = sample.replace("潮位を比べる前に", &"測".repeat(2860));
    let full = from_study(&long)?;
    assert_eq!(full.slides.len(), 12);
    let lecture: String = full
        .slides
        .iter()
        .filter(|s| s.extra["study"]["section"] == "pier")
        .flat_map(|s| &s.items)
        .filter(|i| i.id == "explanation")
        .map(|i| i.text.as_str())
        .collect();
    assert_eq!(
        lecture,
        item("explanation")
            .text
            .replace("潮位を比べる前に", &"測".repeat(2860))
    );
    assert!(convert(&long, &spec)
        .unwrap_err()
        .to_string()
        .contains("explanation"));
    spec["section"] = json!("peak");
    let selected = convert(&long, &spec)?;
    assert_eq!(selected.slides.len(), 1);
    assert!(to_json(&selected)?.len() * 5 < to_json(&full)?.len());
    spec["section"] = json!("pier");
    spec["explanation"] = json!("自分で書いた要点");
    let short = to_json(&convert(&long, &spec)?)?;
    assert!(short.contains("自分で書いた要点"));
    assert!(!short.contains("測測測"));
    for text in ["長".repeat(600), "\r".repeat(15), "\t".repeat(200)] {
        spec["explanation"] = json!(text);
        assert!(convert(sample, &spec).is_err());
    }
    Ok(())
}
