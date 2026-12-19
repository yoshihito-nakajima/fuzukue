use super::{hex, json, Case};
use std::fs;

const DOC: &str = include_str!("../../examples/harness/atlas.json");
const STUDY: &str = include_str!("../../examples/harness/atlas.study.md");
const PNG: &[u8] = include_bytes!("../../examples/beamer-columns/tide-bars.png");

fn setup() -> Case {
    let c = Case::new();
    c.write("content.json", DOC);
    c.write("atlas.study.md", STUDY);
    c.write("tide-bars.png", PNG);
    c.write(
        "talk.json",
        include_str!("../../examples/harness/presentation.json"),
    );
    c.write(
        "appendix.json",
        include_str!("../../examples/harness/appendix.json"),
    );
    c.write(
        "left.json",
        include_str!("../../examples/harness/figure-left.json"),
    );
    c.write(
        "stack.json",
        include_str!("../../examples/harness/stacked.json"),
    );
    c
}

fn args<'a>(cmd: &'a str, layout: &'a str) -> Vec<&'a str> {
    vec![
        cmd,
        "content.json",
        "--study",
        "atlas.study.md",
        "--view",
        "talk.json",
        "--layout",
        layout,
        "--images",
        ".",
    ]
}

#[test]
fn slides_compose_private_selection_check_and_export_both_layouts() {
    let c = setup();
    assert!(c.ok(&["--help"]).contains("slides compose"));
    for layout in ["left.json", "stack.json"] {
        let name = format!("{layout}.slides.json");
        let mut cmd = args("compose", layout);
        cmd.extend(["--out", &name]);
        c.ok(&cmd);
        let bytes = c.bytes(&name);
        c.reject(&cmd);
        assert_eq!(c.bytes(&name), bytes);
        let mut check = args("check", layout);
        check.extend(["--base", &name]);
        assert!(c.ok(&check).contains("4 slides"));
        c.ok(&["validate", &name]);
        let deck = c.json(&name);
        let saved = deck.to_string();
        for excluded in [
            "private-atlas.pdf",
            "tide-bars.png",
            "別版の所在",
            "原文と訳を見比べる",
        ] {
            assert!(!saved.contains(excluded), "{excluded}");
        }
        assert!(saved.contains("読書用の補足"));
        assert_eq!(deck["slides"][3]["id"], "detail-a");
        for ext in ["pdf", "pptx"] {
            let path = format!("{layout}.{ext}");
            c.ok(&["export", &name, "--out", &path]);
            let bytes = c.bytes(&path);
            let data = String::from_utf8_lossy(&bytes);
            for private in [
                "evidence_study",
                "harness_base_sha256",
                "読書用の補足",
                "private-atlas.pdf",
                "tide-bars.png",
                "The blue block",
            ] {
                assert!(!data.contains(private) && !data.contains(&hex(private)));
            }
            if ext == "pdf" {
                assert!(data.starts_with("%PDF-1.7") && data.contains("/Type /Pages /Count 4"));
                assert!(!data.contains(&hex("発表メモ")));
                assert!(data.contains("/Subtype /Image"));
            } else {
                // The existing exporter stores uncompressed XML entries.
                let xml = data
                    .split_once("ppt/slides/slide4.xml")
                    .unwrap()
                    .1
                    .split_once("</p:sld>")
                    .unwrap()
                    .0;
                assert_eq!(xml.matches("<p:pic>").count(), 1);
                assert_eq!(xml.matches("<p:sp>").count(), 7);
                assert!(!xml.contains("<p:grpSp>"));
                for tag in [
                    "name=\"rect mark:edge\"",
                    "name=\"text mark:blue\"",
                    "name=\"text result\"",
                    "<a:srgbClr val=\"FFD68C\">",
                    "<a:t>1</a:t>",
                    "<p:txBody>",
                    "<a:srcRect l=\"10000\" t=\"8000\" r=\"48000\" b=\"10000\"/>",
                ] {
                    assert!(xml.contains(tag), "{tag}");
                }
                assert!(!xml.contains("発表メモ"));
                assert!(
                    data.contains("ppt/notesSlides/notesSlide4.xml") && data.contains("発表メモ")
                );
                // The exporter strips ancillary PNG chunks. The original
                // dimensions and compressed pixels must still be present.
                let path = b"ppt/media/image2.png";
                let start = bytes.windows(path.len()).position(|s| s == path).unwrap() + path.len();
                assert_eq!(&bytes[start..start + 33], &PNG[..33]);
                let idat = PNG.windows(4).position(|s| s == b"IDAT").unwrap();
                let len = u32::from_be_bytes(PNG[idat - 4..idat].try_into().unwrap()) as usize;
                assert!(bytes[start..start + PNG.len()]
                    .windows(len + 4)
                    .any(|s| s == &PNG[idat..idat + 4 + len]));
            }
        }
    }
    // No need for an image directory to compose the locator-only supplement.
    let mut cmd = args("compose", "stack.json");
    cmd.truncate(8);
    cmd[5] = "appendix.json";
    cmd.extend(["--out", "extra.slides.json"]);
    c.ok(&cmd);
    let extra = c.json("extra.slides.json");
    assert_eq!(extra["slides"].as_array().unwrap().len(), 1);
    assert!(!extra.to_string().contains("Omitted private"));
    assert!(extra.get("evidence_figures").is_none());
}

#[test]
fn slides_compose_refresh_keeps_patch_or_reports_conflict_without_writing() {
    let c = setup();
    let mut create = args("compose", "left.json");
    create.extend(["--out", "initial.slides.json"]);
    c.ok(&create);
    c.write(
        "overrides.json",
        json!({"version":1,"edits":[
            {"slide":"detail-a","item":"result","text":"見直した観察結果"},
            {"slide":"detail-a","item":"figure","crop":[0.09,0.07,0.47,0.09]}
        ]})
        .to_string(),
    );
    c.ok(&[
        "edit",
        "initial.slides.json",
        "--patch",
        "overrides.json",
        "--out",
        "draft.slides.json",
    ]);
    let draft = c.bytes("draft.slides.json");
    let mut refresh = args("compose", "stack.json");
    refresh.extend([
        "--base",
        "initial.slides.json",
        "--edited",
        "draft.slides.json",
        "--out",
        "merged.slides.json",
    ]);
    c.ok(&refresh);
    assert!(c
        .json("merged.slides.json")
        .to_string()
        .contains("見直した観察結果"));
    c.write("content.json", DOC.replace("図の左側", "左端"));
    *refresh.last_mut().unwrap() = "bad.slides.json";
    let err = c.run(&refresh, false);
    assert!(
        err.contains("conflict") && err.contains("detail-a/result"),
        "{err}"
    );
    c.absent("bad.slides.json");
    assert_eq!(draft, c.bytes("draft.slides.json"));
    let mut check = args("check", "left.json");
    check.extend(["--base", "initial.slides.json"]);
    assert!(c.run(&check, false).contains("stale"));
}

#[test]
fn slides_compose_requires_explicit_images_and_rejects_links() {
    let c = setup();
    let mut cmd = args("compose", "left.json");
    cmd.truncate(8);
    cmd.extend(["--out", "bad.slides.json"]);
    assert!(c.run(&cmd, false).contains("--images"));
    cmd.extend(["--images", "."]);
    fs::remove_file(c.0.path().join("tide-bars.png")).unwrap();
    c.reject(&cmd);
    #[cfg(unix)]
    {
        c.write("linked.png", PNG);
        std::os::unix::fs::symlink("linked.png", c.0.path().join("tide-bars.png")).unwrap();
        c.reject(&cmd);
    }
    c.absent("bad.slides.json");
}
