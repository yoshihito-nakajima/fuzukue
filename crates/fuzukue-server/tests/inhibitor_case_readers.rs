//! Exercise the shared packaged CLI and both existing v1 readers.

#![cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]

#[allow(dead_code)]
#[path = "../../fuzukue/src/client/study_reader.rs"]
mod study_reader;

#[test]
fn inhibitor_case_packaged_snapshot_opens_in_both_readers() {
    use std::{fs, process::Command};

    let root = tempfile::Builder::new()
        .prefix(".inhibitor-case-readers-")
        .tempdir_in(std::env::current_dir().unwrap())
        .unwrap();
    fs::create_dir(root.path().join("inhibitors")).unwrap();
    fs::write(
        root.path().join("inhibitors/demo.json"),
        include_str!("../../../tests/fixtures/inhibitor-case/inhibitors/demo.json"),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_fuzukue-server"))
            .args(["research-harness", "literature", "--root"])
            .arg(root.path())
            .arg("inhibitor")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let plan = run(&["plan", "demo"]);
    run(&[
        "save",
        "demo",
        "--confirm",
        plan["sha256"].as_str().unwrap(),
    ]);
    let text = fs::read_to_string(
        root.path()
            .join(plan["destination"].as_str().unwrap())
            .join("demo.study.md"),
    )
    .unwrap();
    assert!(text.len() <= 64 * 1024);
    let native = study_reader::parse(&text).unwrap();
    let attributions = native
        .sections
        .iter()
        .find(|section| section.id == "evidence-switch-q")
        .unwrap();
    assert!(attributions.source.title.contains("架空 著者イ"));
    assert!(attributions.source.location.contains("パネル A"));
    assert!(attributions
        .source
        .original
        .as_deref()
        .unwrap()
        .contains("The design"));
    assert!(attributions
        .translation
        .as_deref()
        .unwrap()
        .contains("実験設計"));
    assert!(attributions
        .notes
        .as_deref()
        .unwrap()
        .contains("論証ブロック"));
    assert!(native.sections[0].translation.is_none());
    let html = fuzukue_reading::study::render(&text).unwrap();
    assert!(
        html.contains("架空 著者イ") && html.contains("The design") && html.contains("実験設計")
    );
}
