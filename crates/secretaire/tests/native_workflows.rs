use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn invoke(root: &Path, args: &[&str], input: &str, success: bool) -> String {
    let mut proc = Command::new(env!("CARGO_BIN_EXE_secretaire"))
        .current_dir(root)
        .arg("research-harness")
        .args(args)
        .env("PATH", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    proc.stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = proc.wait_with_output().unwrap();
    assert_eq!(output.status.success(), success, "{args:?} {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn ok(root: &Path, args: &[&str]) -> String {
    invoke(root, args, "", true)
}

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn small_worker_guides_are_bundled_and_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let launcher = root.join("my launcher");
    fs::write(&launcher, "").unwrap();
    let args = [
        "export-worker-skills",
        "workers",
        "--launcher",
        launcher.to_str().unwrap(),
    ];
    ok(&root, &args);
    invoke(&root, &args, "", false);
    for family in ["method", "writing", "slide", "book", "literature"] {
        let path = root.join(format!("workers/{family}-harness"));
        let file = fs::read_to_string(path.join("SKILL.md")).unwrap();
        assert!(
            file.len() < 2048
                && file.contains("my launcher")
                && file.contains(&format!("guide {family}"))
        );
        assert_eq!(path.read_dir().unwrap().count(), 1);
        assert!(ok(&root, &["guide", family]).starts_with("---"));
    }
    assert!(!ok(&root, &["guide", "writing", "references/cards.md"]).is_empty());
    for reference in [
        "../../SKILL.md",
        "references/../../SKILL.md",
        "assets/native.toml",
    ] {
        invoke(&root, &["guide", "method", reference], "", false);
    }
    invoke(
        &root,
        &[
            "export-worker-skills",
            "elsewhere",
            "--launcher",
            "relative",
        ],
        "",
        false,
    );
    assert!(!root.join("elsewhere").exists());
}

#[test]
fn hook_coalesces_scoped_writes_and_protects_human_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    ok(&root, &["writing", "init", "work"]);
    put(
        &root,
        "work/harness.toml",
        "[build]\npdf_command = ['must-never-run']\n",
    );
    let args = ["writing", "--root", "work", "hook", "--no-pdf"];
    let event = json!({"tool_input":{"file_path":"work/structure.yaml","edits":[{"file_path":"work/structure.yaml"}]}}).to_string();
    invoke(&root, &args[..4], &event, false);
    invoke(
        &root,
        &args,
        r#"{"paths":["elsewhere/structure.yaml","work/html/index.html"]}"#,
        true,
    );
    let page = root.join("work/html/read.html");
    assert!(!page.exists());
    assert!(!invoke(&root, &args, &event, true).is_empty());
    assert!(page.is_file());
    assert_eq!(invoke(&root, &args, &event, true), "");
    // A one-section render of the same input is not a full build.
    ok(
        &root,
        &["writing", "--root", "work", "render", "--sections", "1"],
    );
    assert!(!invoke(&root, &args, &event, true).is_empty());
    assert_eq!(invoke(&root, &args, &event, true), "");
    put(
        &root,
        "work/structure.yaml",
        "title: Editing\nsections: []\n",
    );
    let paths = r#"{"cwd":"work","paths":["structure.yaml","structure.yaml"]}"#;
    assert!(!invoke(&root, &args, paths, true).is_empty());
    assert!(fs::read_to_string(&page).unwrap().contains("Editing"));
    fs::write(&page, "hand edit").unwrap();
    put(
        &root,
        "work/structure.yaml",
        "title: Another\nsections: []\n",
    );
    let tex = root.join("work/paper/cards.tex");
    let before = fs::read(&tex).unwrap();
    invoke(&root, &args, paths, false);
    assert_eq!(fs::read(&tex).unwrap(), before);
    assert_eq!(fs::read_to_string(page).unwrap(), "hand edit");
    invoke(&root, &args, r#"{"paths":["work/harness.toml"]}"#, false);
    invoke(&root, &args, r#"{"#, false);
}

#[test]
fn local_literature_search_caps_results_and_omits_private_text() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    put(&root, "lib/harness.toml", "");
    put(&root,"lib/pool/claims/reading.md","---\nid: reading\ntitle: Reading\nsupports: [item]\nagainst: [missing]\n---\nPrivate text.\n");
    put(
        &root,
        "lib/src/catalogue.md",
        "---\nid: catalogue\ntitle: Catalogue\n---\n",
    );
    put(
        &root,
        "lib/pool/records/data.yaml",
        "- id: item\n  src: catalogue\n  title: Reading list\n",
    );
    put(
        &root,
        "lib/search/list.yaml",
        "query: reading confidential\n",
    );
    let run = |cmd: &[&str]| ok(&root, &[&["literature", "--root", "lib"][..], cmd].concat());
    let text = run(&["search", "READING", "--limit", "1"]);
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(result["total"], 3);
    assert_eq!(result["matches"].as_array().unwrap().len(), 1);
    assert_eq!(result["matches"][0]["id"], "reading");
    assert!(!run(&["search", "reading"]).contains("confidential"));
    assert!(!run(&["search", "private"]).contains("Private text"));
    let graph = run(&["diagram", "reading"]);
    assert!(graph.contains("missing (missing)") && graph.contains("supports"));
    invoke(
        &root,
        &[
            "literature",
            "--root",
            "lib",
            "search",
            "q",
            "--limit",
            "201",
        ],
        "",
        false,
    );
}

#[test]
fn direct_deck_fingerprints_match_exported_maps_and_detect_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    put(&root, "lit/harness.toml", "");
    put(
        &root,
        "lit/pool/claims/reading.md",
        "---\nid: reading\next: [survey:toy, paper:lemma]\n---\nReading.\n",
    );
    put(&root, "survey/harness.toml", "");
    put(
        &root,
        "survey/pool/toy.md",
        "---\nid: toy\nkind: definition\n---\n## Statement\nOriginal.\n",
    );
    put(&root, "paper/harness.toml", "");
    let card = "---\nid: lemma\nkind: lemma\nstatus: stated\n---\n## Statement\nOriginal.\n";
    put(&root, "paper/cards/prop/lemma.md", card);
    for (group, dir) in [("writing", "paper"), ("method", "survey")] {
        let json = ok(&root, &[group, "--root", dir, "fingerprints"]);
        put(&root, &format!("{dir}.json"), &json);
    }
    let writing: Value =
        serde_json::from_slice(&fs::read(root.join("paper.json")).unwrap()).unwrap();
    let method: Value =
        serde_json::from_slice(&fs::read(root.join("survey.json")).unwrap()).unwrap();
    put(
        &root,
        "lit/pool/anchors.yaml",
        &format!(
            "reading:\n  paper:lemma: {}\n  survey:toy: {}\n",
            writing["lemma"], method["toy"]
        ),
    );
    let prefix = [
        "literature",
        "--root",
        "lit",
        "export",
        "--method",
        "survey=survey",
        "--writing",
        "paper=paper",
    ];
    let args = |extra: &[&'static str]| [&prefix[..], extra].concat();
    let native = args(&["--native-fingerprints"]);
    let explicit = args(&[
        "--fingerprints",
        "paper=paper.json",
        "--fingerprints",
        "survey=survey.json",
    ]);
    let run = |args: &[&str]| serde_json::from_str::<Value>(&ok(&root, args)).unwrap();
    assert_eq!(run(&explicit)["published"], true);
    assert_eq!(run(&native)["written_files"], 0);
    put(
        &root,
        "paper/cards/prop/lemma.md",
        &card.replace("Original", "Edited"),
    );
    assert_eq!(run(&native)["published"], true);
    assert_eq!(run(&native)["written_files"], 0);
    let manifest = root.join("lit.fuzukue-literature.json");
    let before = fs::read(&manifest).unwrap();
    put(
        &root,
        "survey/pool/figure.md",
        "---\nid: figure\nkind: figure\nimage: ../paper.json\n---\n",
    );
    invoke(&root, &native, "", false);
    assert_eq!(fs::read(&manifest).unwrap(), before);
    put(&root, "fuzukue.toml", "");
    put(
        &root,
        "survey/pool/figure.md",
        "---\nid: figure\nkind: figure\nimage: ../illustrations/test.png\n---\n",
    );
    put(&root, "illustrations/test.png", "synthetic asset");
    put(&root, "survey/src/code.md", "---\nid: code\nkind: source\ncode_root: local\n---\n");
    put(&root, "survey/local/toy.txt", "local");
    put(&root, "survey/pool/run.md", "---\nid: run\nkind: run\nsrc: code\nfiles: [toy.txt, ../../illustrations/plot.txt]\n---\n");
    put(&root, "illustrations/plot.txt", "plot data");
    let scoped = args(&[
        "--native-fingerprints",
        "--method-input",
        "survey=../illustrations",
    ]);
    invoke(&root, &native, "", false);
    run(&scoped);
    assert_eq!(run(&scoped)["written_files"], 0);
    for value in [
        "survey=..",
        "paper=../illustrations",
        "wrong=../illustrations",
        "survey=../../outside",
        "survey=../paper",
    ] {
        invoke(
            &root,
            &args(&["--native-fingerprints", "--method-input", value]),
            "",
            false,
        );
    }
    fs::remove_file(root.join("survey/pool/figure.md")).unwrap();
    for flags in [
        &["--native-fingerprints", "--watch"][..],
        &[
            "--native-fingerprints",
            "--fingerprints",
            "survey=survey.json",
        ],
        &["--native-fingerprints", "--method", "other=../outside"],
    ] {
        invoke(&root, &args(flags), "", false);
    }
}
