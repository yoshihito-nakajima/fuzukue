#![cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};
use tempfile::TempDir;

const EXAMPLE: &str = include_str!("../../../docs/examples/inhibitor-case/inhibitors/demo.json");
const STAGES: [&str; 8] = [
    "00_今回の実験",
    "01_製品情報",
    "02_Background",
    "03_Citations",
    "04_関連する基礎研究",
    "05_実験条件の比較",
    "06_作用機序と予想",
    "07_報告書の論点整理",
];

fn example() -> Value {
    serde_json::from_str(EXAMPLE).unwrap()
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"))
        .arg("--root")
        .arg(root)
        .args(["literature", "inhibitor"])
        .args(args)
        .output()
        .unwrap()
}

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn failed(output: Output) -> String {
    assert!(
        !output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

fn case_root() -> TempDir {
    tempfile::Builder::new()
        .prefix(".inhibitor-case-test-")
        .tempdir_in(std::env::current_dir().unwrap())
        .unwrap()
}

fn put(root: &Path, value: &Value) {
    fs::create_dir_all(root.join("inhibitors")).unwrap();
    fs::write(
        root.join("inhibitors/demo.json"),
        serde_json::to_vec_pretty(value).unwrap(),
    )
    .unwrap();
}

fn plan(root: &Path) -> Value {
    success(run(root, &["plan", "demo"]))
}
fn token(plan: &Value) -> &str {
    plan["sha256"].as_str().unwrap()
}

fn save(root: &Path, plan: &Value) -> PathBuf {
    success(run(root, &["save", "demo", "--confirm", token(plan)]));
    root.join(plan["destination"].as_str().unwrap())
}

fn study(dir: &Path) -> Value {
    let text = fs::read_to_string(dir.join("demo.study.md")).unwrap();
    assert!(text.len() <= 64 * 1024);
    serde_json::from_str(
        text.strip_prefix("```fuzukue-study\n")
            .unwrap()
            .strip_suffix("\n```\n")
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn inhibitor_case_pilot_comparison_and_report() {
    let root = case_root();
    put(root.path(), &example());
    let first = plan(root.path());
    assert_eq!(first, plan(root.path()));
    assert!(!root.path().join("collections").exists());
    assert_eq!(first["counts"]["experiments"], 2);
    assert_eq!(first["readiness"]["mrna"], false);
    let out = save(root.path(), &first);
    assert_eq!(fs::read_dir(&out).unwrap().count(), 9);
    for stage in STAGES {
        assert_eq!(fs::read_dir(out.join(stage)).unwrap().count(), 1);
        assert!(out.join(stage).join("README.md").is_file());
    }
    let comparison = fs::read_to_string(out.join(STAGES[5]).join("README.md")).unwrap();
    for phrase in [
        "モデル条件は一致",
        "増殖中に添加",
        "文献実験の薬剤は該当なし",
        "添加段階",
        "洗浄・除去の操作：今回 未確認",
        "記載なし",
        "該当なし",
        "差あり",
        "共通",
    ] {
        assert!(comparison.contains(phrase), "{phrase}");
    }
    let report = fs::read_to_string(out.join(STAGES[7]).join("README.md")).unwrap();
    for phrase in [
        "報告書 01",
        "先行実験",
        "架空 著者イ",
        "パネル A",
        "タンパク質",
        "mRNA：方向の判断を保留",
        "不足情報と適用上の注意",
    ] {
        assert!(report.contains(phrase), "{phrase}");
    }
    let data = study(&out);
    let sections = data["sections"].as_array().unwrap();
    assert_eq!(sections[0]["chapter"], "第0講");
    assert_eq!(sections[7]["chapter"], "第7講");
    assert!(sections[0]["lecture"]
        .as_str()
        .unwrap()
        .contains("DEMO-SAMPLE"));
    assert!(sections[7]["lecture"]
        .as_str()
        .unwrap()
        .contains("DEMO-RUN"));
    let evidence = sections
        .iter()
        .find(|s| s["id"] == "evidence-switch-q")
        .unwrap();
    assert_eq!(
        evidence["source"]["url"],
        "https://example.invalid/demo-switch"
    );
    assert!(evidence["translation"].as_str().unwrap().contains("\n\n"));
    assert!(evidence["notes"]
        .as_str()
        .unwrap()
        .contains("論証ブロック 1"));
}

#[test]
fn inhibitor_case_ready_chain_preserves_uncertain_direction() {
    let root = case_root();
    let mut value = example();
    let conditions = value["current"].as_object_mut().unwrap();
    for item in conditions
        .values_mut()
        .filter(|item| item["status"] == "not_checked")
    {
        *item = json!({"status":"not_applicable"});
    }
    for (key, val) in [
        ("final_concentration", "合成記号 X"),
        ("continued_exposure", "誘導後の採取まであり"),
        ("wash_removal", "操作なし"),
        ("sampling", "架空採取"),
    ] {
        conditions.insert(key.into(), json!({"status":"observed","value":val}));
    }
    conditions.insert(
        "addition_minute".into(),
        json!({"status":"observed","value":-12}),
    );
    conditions.insert(
        "stimulus_minute".into(),
        json!({"status":"observed","value":4}),
    );
    let conditions = value["current"].clone();
    let source = &mut value["sources"][2];
    source["experiments"][0]["conditions"] = conditions;
    source["experiments"][0]["fit"] = json!("matched");
    source["experiments"][0]["fit_reason"] = json!("合成例の比較条件は共通。");
    let endpoints = [
        "target_activity",
        "pathway",
        "transcription",
        "mrna",
        "differentiation",
    ];
    for step in endpoints {
        source["evidence"].as_array_mut().unwrap().push(json!({
            "id": format!("trace-{step}"), "experiment": "switch", "measure": step,
            "strength": "direct", "verified":true, "summary":"架空の比較で測定した項目。",
            "location":{"figure":"9","methods":"架空の観察","results":"架空の記録"}
        }));
    }
    value["report"]["links"] = json!(endpoints.map(|step| json!({
        "step": step, "strength":"direct", "reasoning":"架空記録の確認範囲に限る。",
        "evidence":[format!("trace-{step}")]
    })));
    value["report"]["phenotype"] = json!({
        "outcome":"架空分化指標","direction":"uncertain","rationale":"架空の指標間で方向がそろわない。"
    });
    put(root.path(), &value);
    let first = plan(root.path());
    assert_eq!(first["readiness"], json!({"mrna":true,"phenotype":true}));
    let out = save(root.path(), &first);
    let data = study(&out);
    assert!(data["sections"][5]["lecture"]
        .as_str()
        .unwrap()
        .contains("-16 分"));
    assert!(data["sections"][7]["lecture"]
        .as_str()
        .unwrap()
        .contains("方向は不確実"));
}

#[test]
fn inhibitor_case_mismatched_direct_and_missing_primary_are_held() {
    let root = case_root();
    let mut value = example();
    value["report"]["links"][0]["evidence"] = json!(["alternate-q"]);
    value["report"]["links"][0]["strength"] = json!("direct");
    value["report"]["links"][0]["reasoning"] = json!("この直接性を今回へ外挿した草稿。");
    value["report"]["mrna"]["direction"] = json!("increase");
    value["report"]["mrna"]["rationale"] = json!("根拠不足の方向草稿。");
    put(root.path(), &value);
    let first = plan(root.path());
    let out = save(root.path(), &first);
    let data = study(&out);
    let lecture = data["sections"][6]["lecture"].as_str().unwrap();
    assert!(lecture.contains("不明・適用保留（入力時の評価：直接）"));
    assert!(lecture.contains("今回への適用：不一致"));
    assert!(!lecture.contains("方向草稿"));
    assert!(!lecture.contains("外挿した草稿"));
    value["report"] = json!({});
    value["sources"].as_array_mut().unwrap().pop();
    value["product"]["claims"][0]["related_evidence"] = json!(["background-q"]);
    put(root.path(), &value);
    let missing = plan(root.path());
    assert!(missing["missing_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["code"] == "primary_evidence_missing"));
}

#[test]
fn inhibitor_case_permissions_and_optional_fields() {
    let root = case_root();
    let mut value = example();
    value["sources"][1]["evidence"][0]["lecture_notes"] = json!("RESTRICTED_LECTURE");
    value["sources"][1]["evidence"][0]["blocks"] = json!([{
        "original":"RESTRICTED_RAW", "translation":"RESTRICTED_TRANSLATION", "translation_notes":"RESTRICTED_NOTES"
    }]);
    let evidence = &mut value["sources"][2]["evidence"][0];
    evidence["verified"] = json!(false);
    evidence["summary"] = json!("UNVERIFIED_SUMMARY");
    evidence["lecture_notes"] = json!("UNVERIFIED_LECTURE");
    evidence["blocks"][0]["original"] = json!("UNVERIFIED_RAW");
    value["sources"][2]["url"] = json!(" ");
    put(root.path(), &value);
    let first = plan(root.path());
    let out = save(root.path(), &first);
    for item in first["files"].as_array().unwrap() {
        let text = fs::read_to_string(out.join(item["path"].as_str().unwrap())).unwrap();
        assert!(!text.contains("RESTRICTED") && !text.contains("UNVERIFIED"));
    }
    let data = study(&out);
    let item = data["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "evidence-switch-q")
        .unwrap();
    assert!(item.get("translation").is_none() && item.get("notes").is_none());
    assert!(item["source"].get("original").is_none() && item["source"].get("url").is_none());
}

#[test]
fn inhibitor_case_template_explicit_root_and_stale_confirmation() {
    let root = case_root();
    let implicit = Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"))
        .args(["literature", "inhibitor", "plan", "demo"])
        .output()
        .unwrap();
    assert!(failed(implicit).contains("explicit --root"));
    assert!(failed(run(root.path(), &["init", "../escape"])).contains("identifier"));
    success(run(root.path(), &["init", "demo"]));
    assert!(!root.path().join("harness.toml").exists());
    let first = plan(root.path());
    failed(run(root.path(), &["init", "demo"]));
    assert_eq!(first, plan(root.path()));
    put(root.path(), &example());
    assert!(failed(run(
        root.path(),
        &["save", "demo", "--confirm", token(&first)]
    ))
    .contains("stale"));
    assert!(!root.path().join("collections").exists());
    fs::write(
        root.path().join("harness.toml"),
        "[schema]\ncontext = \"system\"\n",
    )
    .unwrap();
    let updated = plan(root.path());
    let target = root.path().join(updated["destination"].as_str().unwrap());
    fs::create_dir_all(&target).unwrap();
    assert!(failed(run(
        root.path(),
        &["save", "demo", "--confirm", token(&updated)]
    ))
    .contains("no overwrite"));
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn inhibitor_case_symlink_escape_and_concurrent_save() {
    use std::os::unix::fs::symlink;
    use std::sync::Arc;
    let root = Arc::new(case_root());
    let outside = case_root();
    symlink(outside.path(), root.path().join("inhibitors")).unwrap();
    failed(run(root.path(), &["init", "demo"]));
    fs::write(outside.path().join("demo.json"), EXAMPLE).unwrap();
    failed(run(root.path(), &["plan", "demo"]));
    fs::remove_file(root.path().join("inhibitors")).unwrap();
    put(root.path(), &example());
    let planned = plan(root.path());
    symlink(outside.path(), root.path().join("collections")).unwrap();
    failed(run(
        root.path(),
        &["save", "demo", "--confirm", token(&planned)],
    ));
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
    fs::remove_file(root.path().join("collections")).unwrap();
    let threads = (0..2)
        .map(|_| {
            let (root, hash) = (Arc::clone(&root), token(&planned).to_owned());
            std::thread::spawn(move || {
                run(root.path(), &["save", "demo", "--confirm", &hash])
                    .status
                    .success()
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|ok| *ok)
            .count(),
        1
    );
    assert_eq!(
        fs::read_dir(root.path().join("collections/demo"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn inhibitor_case_rejects_malformed_passages_and_size_limits() {
    let root = case_root();
    let mut value = example();
    value["current"]["addition_minute"] = json!({"status":"observed","value":10});
    value["current"]["removal_minute"] = json!({"status":"observed","value":0});
    put(root.path(), &value);
    assert!(failed(run(root.path(), &["plan", "demo"])).contains("precedes"));
    let mut value = example();
    value["sources"][2]["evidence"][0]["blocks"][0]["translation"] = json!("段落不足");
    put(root.path(), &value);
    assert!(failed(run(root.path(), &["plan", "demo"])).contains("aligned paragraphs"));
    let mut value = example();
    value["sources"][2]["url"] = json!("https://private@example.invalid/");
    put(root.path(), &value);
    assert!(failed(run(root.path(), &["plan", "demo"])).contains("without credentials"));
    let mut value = example();
    value["title"] = json!("<script>private</script>");
    put(root.path(), &value);
    assert!(failed(run(root.path(), &["plan", "demo"])).contains("without HTML"));
    value["title"] = json!("長い合成例");
    value["sources"][2]["evidence"][0]["blocks"][0]["translation"] = json!("あ".repeat(24_000));
    value["sources"][2]["evidence"][0]["blocks"][0]["original"] = json!("One paragraph.");
    put(root.path(), &value);
    assert!(failed(run(root.path(), &["plan", "demo"])).contains("64 KiB"));
    fs::write(
        root.path().join("inhibitors/demo.json"),
        vec![b' '; 262_145],
    )
    .unwrap();
    assert!(failed(run(root.path(), &["plan", "demo"])).contains("256 KiB"));
    assert!(!root.path().join("collections").exists());
}
