use fuzukue_cards::literature::Harness;
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

fn put(root: &Path, path: &str, text: &str) {
    let dest = root.join(path);
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(dest, text).unwrap();
}

fn corpus() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    put(
        base,
        "Library/harness.toml",
        "[project]\ntitle = 'Library'\n",
    );
    put(base, "Library/src/db.md", "---\nid: db\ntitle: 月の目録\nlicense: Research only\nterms_url: https://example.invalid/db\n---\n");
    put(
        base,
        "Library/src/paper.md",
        "---\nid: paper\nlicense: CC-BY-4.0\nterms_url: https://example.invalid/paper\n---\n",
    );
    put(
        base,
        "Library/inbox/query.yaml",
        "date: '2026-01-01'\nquery: private search terms\nsrc: db\nids_file: inbox/hits.txt\n",
    );
    put(
        base,
        "Library/inbox/hits.txt",
        "doi:one\r\n\n{\"id\":\"doi:two\",\"title\":\"Local only\"}\n{\"id\":3}\n",
    );
    put(
        base,
        "Library/inbox/record.yaml",
        "id: moon-1\nsrc: paper\nloc: p. 12\nabout: 月\nconditions: clear skies\n",
    );
    temp
}

fn cli(base: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"));
    cmd.current_dir(base)
        .env("PATH", "")
        .args(["--root", "Library", "literature"]);
    cmd
}

fn run(base: &Path, args: &[&str]) -> Value {
    let output = cli(base).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn reject(base: &Path, args: &[&str]) {
    let output = cli(base).args(args).output().unwrap();
    assert!(!output.status.success(), "{args:?} should be rejected");
}

#[test]
fn local_import_screen_record_review_and_refresh() {
    let temp = corpus();
    let base = temp.path();
    let root = base.join("Library");
    let hits = fs::read(root.join("inbox/hits.txt")).unwrap();
    let import = ["import", "moon", "inbox/query.yaml"];
    run(base, &import);
    reject(base, &import);
    let ledger = run(base, &["ledger", "--json"]);
    assert_eq!(ledger["searches"][0]["remaining"], 3);
    assert!(!ledger.to_string().contains("private search terms"));

    let record = ["record", "moon", "doi:two", "inbox/record.yaml"];
    reject(base, &record);
    run(base, &["screen", "moon", "doi:one", "exclude", "対象外"]);
    reject(base, &["record", "moon", "doi:one", "inbox/record.yaml"]);
    run(base, &["screen", "moon", "doi:two", "include"]);
    run(base, &record);
    reject(base, &record);
    let ledger = run(base, &["ledger", "moon", "--json"]);
    let row = &ledger["searches"][0];
    assert_eq!(row["screened"], 2);
    assert_eq!(row["remaining"], 1);
    assert_eq!(row["results"][2]["id"], "3");
    assert!(row["results"][1].get("title").is_none());
    assert_eq!(row["decisions"]["doi:one"]["reason"], "対象外");
    assert_eq!(row["source_snapshot"]["license"], "Research only");
    assert_eq!(
        row["records"][0]["source_snapshot"]["terms_url"],
        "https://example.invalid/paper"
    );
    assert_eq!(row["records"][0]["loc"], "p. 12");
    assert_eq!(row["records"][0]["hit"], "doi:two");
    assert_eq!(fs::read(root.join("inbox/hits.txt")).unwrap(), hits);

    put(
        &root,
        "pool/claims/first.md",
        "---\nid: first\nsearches: [moon]\nsupports: [moon-1]\n---\n# Findings\n",
    );
    let before = run(base, &["compare", "--json"]);
    assert_eq!(before["claims"]["first"]["review"], "unread");
    put(
        &root,
        "pool/reviews.yaml",
        &json!({
            "first":{"result":"findings", "basis":before["claims"]["first"]["basis"]}
        })
        .to_string(),
    );
    let reviewed = run(base, &["ledger", "--json"]);
    assert_eq!(reviewed["reviews"]["findings"], 1);
    let original = run(base, &["export"]);
    run(base, &["screen", "moon", "3", "exclude"]);
    let updated = run(base, &["export"]);
    assert_ne!(updated["generation"], original["generation"]);
    let file = base.join("Library.fuzukue-literature.json");
    let manifest: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(manifest["entries"][0]["review"], "stale");
    let folder = base.join(format!(
        "Library.literature-{}",
        updated["generation"].as_str().unwrap()
    ));
    let detail: Value =
        serde_json::from_slice(&fs::read(folder.join("0/0.json")).unwrap()).unwrap();
    assert_eq!(detail["searches"][0]["screened"], "3");
    assert_eq!(
        detail["groups"]["supports"][0]["source_info"]["license"],
        "CC-BY-4.0"
    );
    assert!(!detail.to_string().contains("private search terms"));
    assert_eq!(
        Harness::load(&root.canonicalize().unwrap())
            .unwrap()
            .records
            .len(),
        1
    );
}

#[test]
fn screen_preserves_existing_yaml_and_rejects_ambiguous_input() {
    let temp = corpus();
    let base = temp.path();
    let root = base.join("Library");
    let path = "search/old.yml";
    let prior = "# authored locally\r\nquery: 月\r\nids_file: inbox/hits.txt\r\ndecisions:\r\n  'doi:one': exclude # keep this\r\n";
    put(&root, path, prior);
    run(base, &["screen", "old", "doi:two", "include", "先行研究"]);
    let saved = fs::read_to_string(root.join(path)).unwrap();
    assert!(saved.starts_with("# authored locally\r\nquery: 月\r\n"));
    assert!(saved.ends_with("  'doi:one': exclude # keep this\r\n"));
    reject(base, &["screen", "old", "doi:two", "exclude"]);
    reject(base, &["screen", "old", "unlisted", "include"]);
    reject(base, &["screen", "old", "3", "invalid"]);
    reject(base, &["import", "../oops", "inbox/query.yaml"]);
    reject(base, &["import", "other", "../secret.yaml"]);
    put(&root, "inbox/hits.txt", "doi:two\ndoi:two\n");
    reject(base, &["import", "other", "inbox/query.yaml"]);
    reject(base, &["record", "old", "doi:two", "inbox/record.yaml"]);
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), saved);
    assert!(!root.join("search/other.yaml").exists());
    assert!(!root.join("pool/records/moon-1.yaml").exists());
}

#[test]
fn explicit_local_import_preserves_inline_decisions_and_structured_links() {
    let temp = corpus();
    let base = temp.path();
    let root = base.join("Library");
    let import = ["import", "moon", "inbox/query.yaml"];
    let implicit = Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"))
        .current_dir(&root)
        .arg("literature")
        .args(import)
        .output()
        .unwrap();
    assert!(!implicit.status.success());
    assert!(!root.join("search/moon.yaml").exists());
    let query = fs::read_to_string(root.join("inbox/query.yaml")).unwrap();
    put(
        &root,
        "inbox/hits.txt",
        r#"{"id":"doi:two","decisions":"include"}"#,
    );
    put(&root, "inbox/query.yaml", &format!("{query}id: other\n"));
    reject(base, &import);
    put(
        &root,
        "inbox/query.yaml",
        &format!("{query}decisions: {{'doi:two': exclude}}\n"),
    );
    reject(base, &import);
    put(&root, "inbox/query.yaml", &query);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("query.yaml", root.join("inbox/link.yaml")).unwrap();
        reject(base, &["import", "moon", "inbox/link.yaml"]);
    }
    run(base, &import);
    reject(base, &["screen", "moon", "doi:two", "exclude"]);
    let ledger = run(base, &["ledger", "moon", "--json"]);
    assert_eq!(ledger["searches"][0]["results"][0]["decisions"], "include");
    let file = "inbox/record.yaml";
    let input = fs::read_to_string(root.join(file)).unwrap();
    put(
        &root,
        file,
        &format!("{input}ext: {{card: paper, note: preserve}}\n"),
    );
    run(base, &["record", "moon", "doi:two", file]);
    let harness = Harness::load(&root.canonicalize().unwrap()).unwrap();
    let ext = &harness.records["moon-1"].fields["ext"];
    assert_eq!(ext[0]["note"], "preserve");
    assert_eq!(ext[1], "moon");
}

#[test]
fn watcher_keeps_the_last_readable_edition_and_recovers() {
    use std::{
        io::{BufRead, BufReader},
        sync::mpsc,
        thread,
        time::Duration,
    };
    struct Watch(std::process::Child);
    impl Drop for Watch {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let temp = corpus();
    let base = temp.path();
    let source = base.join("Library/src/db.md");
    let original = fs::read_to_string(&source).unwrap();
    let mut watch = Watch(
        cli(base)
            .args(["export", "--watch"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let out = watch.0.stdout.take().unwrap();
    let err = watch.0.stderr.take().unwrap();
    let (notices, rx) = mpsc::channel();
    let errors = notices.clone();
    thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if notices.send(line).is_err() {
                break;
            }
        }
    });
    thread::spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            if errors.send(line).is_err() {
                break;
            }
        }
    });
    let next = || rx.recv_timeout(Duration::from_secs(15)).unwrap();
    let before: Value = serde_json::from_str(&next()).unwrap();
    let manifest = base.join("Library.fuzukue-literature.json");
    let previous = fs::read(&manifest).unwrap();
    fs::write(&source, "incomplete").unwrap();
    assert!(next().contains("Literature refresh failed"));
    assert_eq!(fs::read(&manifest).unwrap(), previous);
    fs::write(source, original.replace("月の目録", "New title")).unwrap();
    let refreshed: Value = serde_json::from_str(&next()).unwrap();
    assert_ne!(before["generation"], refreshed["generation"]);
    let current: Value = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
    assert_eq!(current["generation"], refreshed["generation"]);
    assert_eq!(current["entries"][0]["title"], "New title");
    let old = base.join(format!(
        "Library.literature-{}/0/0.json",
        before["generation"].as_str().unwrap()
    ));
    let prior: Value = serde_json::from_slice(&fs::read(old).unwrap()).unwrap();
    assert_eq!(prior["source_info"]["title"], "月の目録");
}

#[test]
fn freeze_check_and_apply_selected_reviews() {
    let tmp = corpus();
    let base = tmp.path();
    let root = base.join("Library");
    run(base, &["import", "moon", "inbox/query.yaml"]);
    run(base, &["screen", "moon", "doi:two", "include"]);
    assert_eq!(run(base, &["queue"])[0]["state"], "unread");
    run(base, &["record", "moon", "doi:two", "inbox/record.yaml"]);
    assert_eq!(run(base, &["queue"])[0]["state"], "recorded");
    put(&root, "inbox/latest.txt", "doi:two\nnew\n");
    assert_eq!(
        run(base, &["search-diff", "moon", "inbox/latest.txt"]),
        json!({"kept":1,"added":["new"],"removed":["3","doi:one"]})
    );
    for id in ["first", "second"] {
        put(
            &root,
            &format!("pool/claims/{id}.md"),
            &format!("---\nid: {id}\nsupports: [moon-1]\n---\n# Findings\n"),
        );
    }
    assert_eq!(run(base, &["check"])["summary"]["claims"], 2);
    assert_eq!(run(base, &["closure", "first"]), json!(["first", "moon-1"]));
    assert_eq!(
        run(base, &["impact", "moon-1"]),
        json!(["first", "moon-1", "second"])
    );
    assert_eq!(
        run(base, &["fingerprints"])["first"],
        run(base, &["show", "first"])["status"]["basis"]["first"]
    );
    let freeze = ["review-input", "--out", "inbox/frozen"];
    reject(base, &["review-input", "--out", "../escape"]);
    assert_eq!(run(base, &freeze)["frozen"], 2);
    reject(base, &freeze);
    let packet = fs::read_to_string(root.join("inbox/frozen/cards.md")).unwrap();
    assert!(packet.contains("<!-- CONTEXT moon-1 -->") && !packet.contains("private search terms"));
    let apply = [
        "record-review",
        "--manifest",
        "inbox/frozen/manifest.json",
        "--report",
        "inbox/report",
    ];
    let path = root.join("pool/reviews.yaml");
    put(
        &root,
        "inbox/report",
        "CLAIM first | ok\nCLAIM first | ok\n",
    );
    reject(base, &apply);
    assert!(!path.exists());
    put(
        &root,
        "inbox/report",
        "CLAIM first | major | unclear | clarify\nCLAIM second | ok\n",
    );
    assert_eq!(
        run(base, &[apply.as_slice(), &["--ids", "first"]].concat())["recorded"],
        1
    );
    assert_eq!(
        run(base, &["ledger", "--json"])["reviews"],
        json!({"findings":1,"unread":1})
    );
    let saved = format!("# keep this note\n{}", fs::read_to_string(&path).unwrap());
    fs::write(&path, &saved).unwrap();
    let second = root.join("pool/claims/second.md");
    let body = fs::read_to_string(&second).unwrap();
    fs::write(&second, format!("{body}\n## Claim\nRevised text\n")).unwrap();
    reject(base, &apply);
    assert_eq!(fs::read_to_string(&path).unwrap(), saved);
    fs::write(&second, body).unwrap();
    assert_eq!(run(base, &apply)["recorded"], 2);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .starts_with("# keep this note\n"));
    assert_eq!(
        run(base, &["ledger", "--json"])["reviews"],
        json!({"findings":1,"pass":1})
    );
    put(
        &root,
        "inbox/report",
        "CLAIM first | ok\nCLAIM second | ok\n",
    );
    run(base, &apply);
    let review = run(base, &["show", "first"]);
    assert!(review["review"].get("severity").is_none());
    assert_eq!(review["review"]["result"], "pass");
}
