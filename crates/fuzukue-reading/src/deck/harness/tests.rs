use super::*;
use crate::deck::{parse, to_json, Editor};

const INPUT: &str = include_str!("../../../examples/harness/atlas.json");
const STUDY: &str = include_str!("../../../examples/harness/atlas.study.md");
const LEFT: &str = include_str!("../../../examples/harness/figure-left.json");
const STACK: &str = include_str!("../../../examples/harness/stacked.json");
const VIEW: &str = include_str!("../../../examples/harness/study.json");
const PNG: &[u8] = include_bytes!("../../../examples/beamer-columns/tide-bars.png");

fn make(input: &str, layout: &str) -> Result<Deck> {
    compose(input, STUDY, VIEW, layout, |file| {
        assert_eq!(file, "tide-bars.png");
        Ok(PNG.to_vec())
    })
}

fn item<'a>(s: &'a Slide, id: &str) -> &'a Item {
    s.items.iter().find(|i| i.id == id).unwrap()
}

#[test]
fn slide_harness_layouts_share_content_and_crop_anchors() -> Result<()> {
    let left = make(INPUT, LEFT)?;
    let stacked = make(INPUT, STACK)?;
    assert_eq!(
        left.extra["evidence_study"],
        stacked.extra["evidence_study"]
    );
    assert_eq!(
        left.extra["evidence_figures"],
        stacked.extra["evidence_figures"]
    );
    for (a, b) in left.slides.iter().zip(&stacked.slides) {
        assert_eq!(
            (&a.id, &a.notes, a.items.len()),
            (&b.id, &b.notes, b.items.len())
        );
        for (i, j) in a.items.iter().zip(&b.items) {
            assert_eq!(
                (&i.id, &i.kind, &i.text, &i.source, &i.src, &i.link, &i.extra),
                (&j.id, &j.kind, &j.text, &j.source, &j.src, &j.link, &j.extra)
            );
        }
    }
    let a = &left.slides[3];
    let b = &stacked.slides[3];
    assert!(item(a, "figure").x < item(a, "prior").x);
    assert!(item(b, "figure").y + item(b, "figure").h < item(b, "prior").y);
    for s in [&left.slides[2], a, &stacked.slides[2], b] {
        let image = item(s, "figure");
        let mark = item(s, "mark:blue");
        let [l, t, r, b] = image.crop.unwrap_or_default();
        assert!((l + (mark.x - image.x) / image.w * (1. - l - r) - 0.265).abs() < 1e-8);
        assert!((t + (mark.y - image.y) / image.h * (1. - t - b) - 0.13).abs() < 1e-8);
        assert!((image.w / image.h - 620. * (1. - l - r) / (640. * (1. - t - b))).abs() < 1e-8);
    }
    assert_eq!(
        item(a, "result").extra["locators"][0],
        json!({"section":"plate","figure":"Fig1","panel":"A","page":7})
    );
    assert_eq!(
        item(a, "meaning").extra["evidence_sections"],
        json!(["plate", "route"])
    );
    assert_eq!(
        item(&left.slides[0], "edition").extra["field"]["state"],
        "unknown"
    );
    let lesson = &left.slides[4];
    assert!(item(lesson, "original").text.contains("blue block"));
    assert!(item(lesson, "translation").text.contains("左にある"));
    assert!(item(lesson, "commentary").text.contains("凡例"));
    assert_eq!(parse(&to_json(&left)?)?, left);
    Ok(())
}

#[test]
fn slide_harness_manual_retarget_and_refresh_by_id() -> Result<()> {
    let base = parse(&to_json(&make(INPUT, LEFT)?)?)?;
    let mut editor = Editor::new(base.clone())?;
    editor.move_items("detail-a", &["mark:blue"], 2., 0.)?;
    let moved = item(&editor.deck().slides[3], "mark:blue").extra["anchor"].clone();
    assert_ne!(moved, item(&base.slides[3], "mark:blue").extra["anchor"]);
    editor.crop("detail-a", "figure", Some([0.08, 0.04, 0.42, 0.04]))?;
    assert!(layout::attached(
        &editor.deck().slides[3],
        item(&editor.deck().slides[3], "mark:blue")
    )?);
    assert!(editor.undo()?);
    assert!(editor.redo()?);
    assert!(editor
        .crop("detail-a", "figure", Some([0.4, 0., 0., 0.]))
        .is_err());
    editor.change(|d| {
        let s = &mut d.slides[3];
        s.notes = "Edited notes".into();
        s.items.iter_mut().find(|i| i.id == "result").unwrap().text = "Manual".into();
        Ok(())
    })?;
    let changed = INPUT.replace("しおりの色から", "しおりから");
    let view = r#"{"version":1,"id":"study","slides":["detail-a","pathway"]}"#;
    let next = compose(&changed, STUDY, view, STACK, |_| Ok(PNG.to_vec()))?;
    let merged = refresh(next.clone(), &base, editor.deck())?;
    let first = &merged.slides[0];
    assert_eq!(first.notes, "Edited notes");
    assert_eq!(item(first, "result").text, "Manual");
    assert_eq!(item(first, "mark:blue").extra["anchor"], moved);
    assert!(layout::attached(first, item(first, "mark:blue"))?);
    assert_eq!(merged.slides[1], next.slides[1]);
    assert_eq!(refresh(next.clone(), &next, &merged)?, merged);
    assert!(refresh(next.clone(), editor.deck(), editor.deck()).is_err());
    let both = make(&INPUT.replace("図の左側", "左端"), LEFT)?;
    assert!(
        format!("{:#}", refresh(both, &base, editor.deck()).unwrap_err())
            .contains("detail-a/result")
    );
    let mut more = editor.into_deck();
    more.slides[0].items.pop();
    assert!(refresh(next, &base, &more).is_err());
    Ok(())
}

#[test]
fn slide_harness_rejects_missing_evidence_and_unsafe_inputs_before_read() {
    let no_read = |doc: &str, study: &str| {
        format!(
            "{:#}",
            compose(doc, study, VIEW, LEFT, |_| panic!("unauthorized read")).unwrap_err()
        )
    };
    assert!(no_read(INPUT, &STUDY.replace("別版", "古い版")).contains("stale Study"));
    for (old, new, reason) in [
        ("tide-bars.png", "../bad.png", "relative PNG"),
        (
            "tide-bars.png",
            "https://example.invalid/bad.png",
            "relative PNG",
        ),
        ("\"permitted\":true", "\"permitted\":false", "permission"),
        (
            "\"permitted\":true",
            "\"permitted\":false,\"permitted\":true",
            "duplicate JSON",
        ),
        ("図鑑に登場", "/private/notes.pdf 図鑑に登場", "local path"),
        (
            "\"section\":\"catalog\"",
            "\"section\":\"missing\"",
            "missing Study",
        ),
        ("\"panel\":\"A\"", "\"panel\":\"X\"", "missing figure"),
        (
            "\"state\":\"unknown\"",
            "\"state\":\"observed\"",
            "missing evidence",
        ),
        (
            "\"state\":\"unknown\"",
            "\"state\":\"unknown\",\"text\":\"guess\"",
            "must stay blank",
        ),
    ] {
        let err = no_read(&INPUT.replace(old, new), STUDY);
        assert!(err.contains(reason), "{old} {err}");
    }
    let restricted = STUDY.replace("架空の教材。転載・改変可。", "転載不可");
    let pinned = INPUT.replace(&digest(STUDY.as_bytes()), &digest(restricted.as_bytes()));
    assert!(no_read(&pinned, &restricted).contains("permission"));
    let err = compose(INPUT, STUDY, VIEW, LEFT, |_| Ok(vec![0])).unwrap_err();
    assert!(err.to_string().contains("stale figure"));
}

#[test]
fn slide_harness_reports_layout_targets() {
    for (old, new, reason) in [
        ("\"point\"", "\"new-role\"", "unmapped a; add slots.point"),
        ("468,228", "468,96", "collision with a"),
        ("456,108", "456,20", "text overflow"),
        ("468,360", "568,360", "overflow"),
    ] {
        let err = format!("{:#}", make(INPUT, &LEFT.replace(old, new)).unwrap_err());
        assert!(err.contains(reason), "{err}");
    }
    let err = format!(
        "{:#}",
        make(&INPUT.replace("0.1,0.08,0.48", "0.3,0.08,0.48"), LEFT).unwrap_err()
    );
    assert!(
        err.contains("mark blue") && err.contains("outside crop"),
        "{err}"
    );
}

#[test]
fn slide_harness_reviewed_source_refresh_rechecks_manual_overrides() -> Result<()> {
    let base = make(INPUT, LEFT)?;
    let changed = STUDY.replace("左にある。", "左側にある。");
    let updated = INPUT.replace(&digest(STUDY.as_bytes()), &digest(changed.as_bytes()));
    let next = compose(&updated, &changed, VIEW, LEFT, |_| Ok(PNG.to_vec()))?;
    let mut draft = base.clone();
    draft.slides[3].notes = "Keep this note".into();
    let refreshed = refresh(next.clone(), &base, &draft)?;
    assert_eq!(refreshed.slides[3].notes, "Keep this note");
    assert!(item(&refreshed.slides[4], "translation")
        .text
        .contains("左側にある。"));
    draft.slides[3]
        .items
        .iter_mut()
        .find(|i| i.id == "result")
        .unwrap()
        .text = "Manual".into();
    let err = format!("{:#}", refresh(next, &base, &draft).unwrap_err());
    assert!(
        err.contains("detail-a/result") && err.contains("changed Study"),
        "{err}"
    );
    let revised = make(&INPUT.replace("自作図・再利用可", "改訂図・再利用可"), LEFT)?;
    let err = format!("{:#}", refresh(revised, &base, &draft).unwrap_err());
    assert!(
        err.contains("detail-a/result") && err.contains("permission changed"),
        "{err}"
    );
    Ok(())
}

#[test]
fn slide_harness_locator_only_has_no_implicit_excerpts() {
    let only = r#"{"version":1,"id":"appendix","slides":["appendix"]}"#;
    let mut content: Value = serde_json::from_str(INPUT).unwrap();
    content["slides"][5]["fields"][0]["read"] = json!("original");
    let err = compose(&content.to_string(), STUDY, only, LEFT, |_| {
        panic!("unused figure")
    })
    .unwrap_err();
    assert!(format!("{err:#}").contains("unlicensed"));
}
