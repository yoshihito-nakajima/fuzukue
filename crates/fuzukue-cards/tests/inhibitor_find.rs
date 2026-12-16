use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn put(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn corpus() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "Library/harness.toml", "[schema]\n");
    dir
}

fn cli(base: &Path, explicit: bool) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"));
    command.current_dir(base);
    if explicit {
        command.args(["--root", "Library"]);
    }
    command.args(["literature", "inhibitor-find"]);
    command
}

fn run(base: &Path, args: &[&str]) -> Value {
    let output = cli(base, true).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn ids(result: &Value, route: usize) -> Vec<&str> {
    result["routes"][route]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect()
}

#[test]
fn inhibitor_find_four_routes_preserve_experiment_provenance() {
    let dir = corpus();
    let root = dir.path().join("Library");
    put(
        &root,
        "src/paper.md",
        "---\nid: paper\ntitle: Synthetic study\npmid: 999999991\ndoi: 10.0000/synthetic\n---\n",
    );
    put(
        &root,
        "pool/items.yaml",
        "synthetic-item: {name: Demo-41, aliases: ['Fixture Agent']}\n",
    );
    put(
        &root,
        "pool/records/sample.yaml",
        r#"
- id: experiment-a
  src: paper
  about: {intervention: fixture-agent, system: myoblasts, process: differentiation}
  loc: {figure: '2', panel: A, file: local/private.pdf}
- id: experiment-b
  src: paper
  about: {item: synthetic-item, process: 筋分化}
  figure: 2B
- id: experiment-c
  src: paper
  about: {intervention: Extra—Agentを使用, system: synthetic epithelial model}
- id: experiment-d
  src: paper
  about: {target: Demo Kinase, process: differentiation}
- id: experiment-e
  src: paper
  about: {target: Demo-Kinase, gene: FixtureG2}
- id: boundary
  src: paper
  about: {intervention: Demo410, target: Demo KinaseX, gene: FixtureG20, process: myogenesis}
"#,
    );
    put(
        &root,
        "src/indirect.md",
        "---\nid: indirect\n---\nDemo Kinase in skeletal muscle differentiation.\n",
    );
    put(
        &root,
        "pool/claims/context.md",
        "---\nid: context\ncontext: [experiment-d]\n---\nDemo Kinase and FixtureG-2.\n",
    );

    let args = [
        "--drug",
        "DEMO 41",
        "--alias",
        "Extra Agent",
        "--alias",
        "extra-agent",
        "--target",
        "demo-kinase",
        "--gene",
        "FixtureG2",
    ];
    let result = run(dir.path(), &args);
    assert_eq!(ids(&result, 0), ["experiment-a", "experiment-b"]);
    assert_eq!(ids(&result, 1), ["experiment-c"]);
    assert_eq!(ids(&result, 2), ["experiment-d", "indirect"]);
    assert_eq!(ids(&result, 3), ["experiment-e", "context"]);
    let first = &result["routes"][0]["candidates"][0];
    assert_eq!(first["source_ids"], json!(["paper"]));
    assert_eq!(first["citation"]["pmid"], 999999991);
    assert_eq!(first["citation"]["doi"], "10.0000/synthetic");
    assert_eq!(first["locations"]["loc"], json!({"figure":"2","panel":"A"}));
    assert_eq!(first["matched"]["compound"], json!(["Fixture Agent"]));
    assert_eq!(first["candidate_only"], true);
    assert_eq!(
        result["routes"][0]["candidates"][1]["item_ids"],
        json!(["synthetic-item"])
    );
    assert_eq!(
        result["routes"][3]["candidates"][1]["record_ids"],
        json!(["experiment-d"])
    );
    let limited = run(dir.path(), &[args.as_slice(), &["--limit", "1"]].concat());
    assert_eq!(ids(&limited, 0), ["experiment-a"]);
    assert_eq!(limited["routes"][0]["total"], 2);
    assert_eq!(limited["routes"][0]["returned"], 1);
    assert_eq!(limited["routes"][0]["truncated"], true);
}

#[test]
fn inhibitor_find_reads_hit_metadata_without_inheriting_the_search_query() {
    let dir = corpus();
    let root = dir.path().join("Library");
    let ledger = r#"
query: unrelated words about clocks
hits:
  "PMID:999999992": {title: Demo41 in an epithelial model}
  "PMID:999999993": {title: An unrelated result}
ids_file: search/inline.txt
decisions:
  "PMID:999999994": {decision: include}
"#;
    let inline = concat!(
        "PMID:999999992\n",
        "{\"id\":\"PMID:999999994\",\"title\":\"Demo-41 in another assay\",\"doi\":\"10.0000/inline\"}\n",
        "{\"id\":\"PMID:999999994\",\"title\":\"Demo-41 in another assay\",\"doi\":\"10.0000/inline\"}\n",
        "{\"id\":\"doi:10.0000/excluded\",\"title\":\"Demo 41 in a cell model\",\"decisions\":\"exclude\"}\n"
    );
    put(&root, "search/unrelated.yaml", ledger);
    put(&root, "search/inline.txt", inline);
    put(
        &root,
        "search/query-only.yaml",
        r#"
query: Demo 41 in myoblast differentiation with Demo Kinase
hits:
  "PMID:999999995": {title: A completely unrelated result}
"#,
    );
    let result = run(
        dir.path(),
        &["--drug", "Demo-41", "--target", "Demo Kinase"],
    );
    assert!(ids(&result, 0).is_empty());
    assert_eq!(
        ids(&result, 1),
        ["PMID:999999994", "doi:10.0000/excluded", "PMID:999999992"]
    );
    assert!(ids(&result, 2).is_empty());
    let rows = result["routes"][1]["candidates"].as_array().unwrap();
    assert_eq!(rows[0]["screening"], "included");
    assert_eq!(rows[0]["citation"]["doi"], "10.0000/inline");
    assert_eq!(rows[1]["screening"], "excluded");
    assert_eq!(rows[2]["screening"], "unscreened");
    assert_eq!(rows[2]["citation"]["pmid"], "999999992");
    assert!(rows
        .iter()
        .all(|row| row["kind"] == "ledger_hit" && row["candidate_only"] == true));
    assert_eq!(
        fs::read_to_string(root.join("search/unrelated.yaml")).unwrap(),
        ledger
    );
    assert_eq!(
        fs::read_to_string(root.join("search/inline.txt")).unwrap(),
        inline
    );
    assert!(!root.join("pool").exists());
}

#[test]
fn inhibitor_find_ignores_derived_description_keys_and_file_paths() {
    let dir = corpus();
    let root = dir.path().join("Library");
    put(&root, "src/catalogue.md", "---\nid: catalogue\n---\n");
    put(
        &root,
        "pool/records/vendor.yaml",
        r#"
- id: description
  src: catalogue
  provenance: primary
  value:
    text: Demo 41 is listed in the manufacturer catalogue.
    keys: [Demo-Kinase, differentiation, myoblasts, FixtureG2]
    file: originals/private-source.txt
  loc: {file: /private/source.txt, section: Product description}
"#,
    );
    let result = run(
        dir.path(),
        &[
            "--drug",
            "Demo41",
            "--target",
            "Demo Kinase",
            "--gene",
            "FixtureG2",
        ],
    );
    for route in [0, 2, 3] {
        assert!(ids(&result, route).is_empty());
    }
    assert_eq!(ids(&result, 1), ["description"]);
    let row = &result["routes"][1]["candidates"][0];
    assert_eq!(row["candidate_only"], true);
    assert_eq!(
        row["locations"]["loc"],
        json!({"section":"Product description"})
    );
    assert!(!result.to_string().contains("private"));
    assert!(!result.to_string().contains("primary"));
}

#[test]
fn inhibitor_find_empty_routes_and_invalid_arguments() {
    let dir = corpus();
    let args = ["--drug", "Demo41", "--target", "Demo Kinase"];
    let result = run(dir.path(), &args);
    assert_eq!(result["version"], 1);
    assert_eq!(result["limit_per_route"], 20);
    for route in result["routes"].as_array().unwrap() {
        assert_eq!(route["total"], 0);
        assert_eq!(route["candidates"], json!([]));
        assert!(route["next_search_hint"].as_str().is_some());
    }
    assert!(result["routes"][3]["next_search_hint"]
        .as_str()
        .unwrap()
        .contains("--gene"));
    assert!(!cli(dir.path(), false)
        .args(args)
        .output()
        .unwrap()
        .status
        .success());
    for invalid in [
        vec!["--drug", "Demo41"],
        vec!["--drug", " ", "--target", "Demo Kinase"],
        [args.as_slice(), &["--limit", "0"]].concat(),
        [args.as_slice(), &["--limit", "201"]].concat(),
        [args.as_slice(), &["--out", "somewhere"]].concat(),
    ] {
        assert!(!cli(dir.path(), true)
            .args(invalid)
            .output()
            .unwrap()
            .status
            .success());
    }
}
