use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

use serde_json::Value;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

fn copy_layout(from: &str, to: &Path) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(from);
    for entry in WalkDir::new(&from) {
        let entry = entry.unwrap();
        let dest = to.join(entry.path().strip_prefix(&from).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(dest).unwrap();
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn cli(root: &Path, args: &[&str]) -> Output {
    let start = Instant::now();
    let result = Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"))
        .env("PATH", "")
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    eprintln!(
        "{} took {:.3} ms",
        args.join(" "),
        start.elapsed().as_secs_f64() * 1000.0
    );
    result
}

fn ok(root: &Path, args: &[&str]) -> Vec<u8> {
    let result = cli(root, args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn json(root: &Path, args: &[&str]) -> Value {
    serde_json::from_slice(&ok(root, args)).unwrap()
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    WalkDir::new(root)
        .into_iter()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            (
                entry.path().strip_prefix(root).unwrap().to_owned(),
                fs::read(entry.path()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn template_layout_keeps_course_keys_order_and_markdown_parts() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("templates/book", &root.join("template"));
    let before = snapshot(root);
    let structure = json(root, &["book", "structure", "template"]);
    let section = &structure["sections"][0];
    assert_eq!(section["key"], "s1-第1章-章の題");
    assert_eq!(
        section["cards"],
        serde_json::json!(["ch1-intro", "ch1-def-example", "ch1-thm-example"])
    );
    assert!(structure["layout"]["sections"][0]["items"][1]["subsection"].is_string());
    let key = section["key"].as_str().unwrap();
    let excerpt = json(root, &["book", "excerpt", "template", "--section", key]);
    assert_eq!(&excerpt["section"], section);
    let card = &excerpt["cards"][2];
    assert_eq!(card["citation"], "books/original.pdf#15 Theorem 1.4");
    assert_eq!(card["manuscript_ranges"], serde_json::json!([]));
    assert_eq!(card["parts"][0]["first_line"], 11);
    assert_eq!(card["parts"][1]["part"], "proof");
    assert!(!card.to_string().contains("詰まったところ"));
    assert_eq!(before, snapshot(root));
}

#[test]
fn imported_excerpt_tracks_card_bytes_and_manuscript_drift() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("tests/fixtures/latex-book", &root.join("original"));
    ok(
        root,
        &["import-latex", "original/main.tex", "deck", "--no-verify"],
    );
    let layout = json(root, &["book", "structure", "deck"]);
    let sections = layout["layout"]["sections"].as_array().unwrap();
    assert!(sections.iter().any(|s| s["level"] == "chapter"));
    assert!(sections
        .iter()
        .flat_map(|s| s["items"].as_array().unwrap())
        .any(|item| item["proof"] == "thm-sample"));
    let before = snapshot(root);
    let args = ["book", "excerpt", "deck", "--card", "thm-sample"];
    let excerpt = json(root, &args);
    assert_eq!(excerpt["source_base"], "original");
    let card = &excerpt["cards"][0];
    for (index, name) in ["statement", "proof"].into_iter().enumerate() {
        let part = &card["parts"][index];
        let path = format!("deck/cards/thm-sample/{name}.tex");
        assert_eq!(part["path"], path);
        assert_eq!(part["text"], fs::read_to_string(root.join(path)).unwrap());
        assert_eq!(part["first_line"], 1);
        let text = part["text"].as_str().unwrap();
        assert_eq!(part["last_line"], text.split_inclusive('\n').count());
        assert_eq!(part["sha256"], format!("{:x}", Sha256::digest(text)));
    }
    let ranges = card["manuscript_ranges"].as_array().unwrap();
    assert!(!ranges.is_empty() && ranges.iter().all(|range| range["status"] == "matched"));
    assert!(ranges.iter().any(|range| range["origin"] == "proof"));
    assert_eq!(json(root, &["book", "sync", "deck"])["ok"], true);
    assert_eq!(before, snapshot(root));

    let statement = root.join("deck/cards/thm-sample/statement.tex");
    let local_edit = format!(
        "{}\n% Local comment\n",
        card["parts"][0]["text"].as_str().unwrap()
    );
    fs::write(statement, &local_edit).unwrap();
    let local = json(root, &args);
    assert_eq!(local["cards"][0]["parts"][0]["text"], local_edit);
    assert_ne!(
        local["cards"][0]["parts"][0]["sha256"],
        card["parts"][0]["sha256"]
    );
    assert_eq!(
        local["cards"][0]["manuscript_ranges"],
        card["manuscript_ranges"]
    );

    let path = root.join("original/chapters/sections/details.tex");
    fs::write(
        &path,
        fs::read_to_string(&path)
            .unwrap()
            .replace("1+1=2.", "2+2=4."),
    )
    .unwrap();
    let edited = snapshot(root);
    let drifted = json(root, &args);
    assert_eq!(drifted["cards"][0]["parts"], local["cards"][0]["parts"]);
    assert!(drifted["cards"][0]["manuscript_ranges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|range| range["origin"] == "statement" && range["status"] == "changed"));
    let sync = cli(root, &["book", "sync", "deck"]);
    assert_eq!(sync.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&sync.stdout).unwrap();
    assert!(report["stale_cards"]["thm-sample"].is_array());
    assert_eq!(edited, snapshot(root));
}

#[test]
fn folder_excerpt_writes_fresh_output_and_protects_edits() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("examples/lab/books/concentration-notes", &root.join("book"));
    let before = snapshot(root);
    let args = [
        "book",
        "excerpt",
        "book",
        "--card",
        "ch1-prop-median-vs-mean",
    ];
    let expected = ok(root, &args);
    let mut save = args.to_vec();
    save.extend(["--out", "excerpt.json"]);
    ok(root, &save);
    assert_eq!(fs::read(root.join("excerpt.json")).unwrap(), expected);
    fs::write(root.join("excerpt.json"), "Edited draft and comments").unwrap();
    assert!(!cli(root, &save).status.success());
    assert_eq!(
        fs::read_to_string(root.join("excerpt.json")).unwrap(),
        "Edited draft and comments"
    );
    fs::remove_file(root.join("excerpt.json")).unwrap();
    assert_eq!(before, snapshot(root));
    assert!(!cli(
        root,
        &[
            "book",
            "excerpt",
            "book",
            "--card",
            "unknown",
            "--out",
            "missing.json"
        ]
    )
    .status
    .success());
    assert!(!root.join("missing.json").exists());
}

#[test]
fn course_outline_uses_saved_order_and_preserves_the_ledger() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("templates/book", &root.join("book"));
    let lecture = root.join("lecture");
    fs::create_dir_all(lecture.join("cards")).unwrap();
    fs::write(
        lecture.join("deck.toml"),
        "kind = 'notes'\ntitle = 'Synthetic lecture'\n",
    )
    .unwrap();
    fs::write(
        lecture.join("course.toml"),
        r#"# Keep this ledger comment.
schema = 1
book = "book"
[[section]]
key = "start"
title = "Opening"
status = "written"
cards = ["lec-start.2", "lec-start"]
[[section]]
key = "next"
title = "In progress"
status = "writing"
"#,
    )
    .unwrap();
    for id in ["lec-start", "lec-start.2"] {
        fs::write(
            lecture.join(format!("cards/{id}.md")),
            format!("---\nid: {id}\nfrom: book#start\n---\nDraft.\n<!-- Keep this comment. -->\n"),
        )
        .unwrap();
    }
    fs::write(
        lecture.join("structure.yaml"),
        "# Hand-edited outline\nsections: []\n",
    )
    .unwrap();
    let before = snapshot(root);
    let bytes = ok(root, &["book", "course-structure", "lecture"]);
    let outline: serde_yaml::Value = serde_yaml::from_slice(&bytes).unwrap();
    let sections = outline["sections"].as_sequence().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0]["key"].as_str(), Some("start"));
    assert_eq!(sections[0]["items"][0].as_str(), Some("lec-start.2"));
    assert_eq!(sections[0]["items"][1].as_str(), Some("lec-start"));
    assert!(!cli(
        root,
        &[
            "book",
            "course-structure",
            "lecture",
            "--out",
            "lecture/structure.yaml"
        ]
    )
    .status
    .success());
    assert_eq!(before, snapshot(root));
    fs::remove_file(lecture.join("cards/lec-start.2.md")).unwrap();
    assert!(!cli(
        root,
        &[
            "book",
            "course-structure",
            "lecture",
            "--out",
            "invalid.yaml"
        ]
    )
    .status
    .success());
    assert!(!root.join("invalid.yaml").exists());
}

#[cfg(unix)]
#[test]
fn excerpt_rejects_escaping_outputs_and_existing_symlinks() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("templates/book", &root.join("book"));
    let outside = tempfile::tempdir_in(".").unwrap();
    fs::write(outside.path().join("comments"), "Keep external comments").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("escape")).unwrap();
    std::os::unix::fs::symlink(root.join("book/structure.yaml"), root.join("existing")).unwrap();
    for path in [
        "escape/comments",
        "escape/new.json",
        "existing",
        "../new.json",
    ] {
        assert!(!cli(
            root,
            &[
                "book",
                "excerpt",
                "book",
                "--card",
                "ch1-intro",
                "--out",
                path
            ]
        )
        .status
        .success());
    }
    assert!(!outside.path().join("new.json").exists());
    assert_eq!(
        fs::read_to_string(outside.path().join("comments")).unwrap(),
        "Keep external comments"
    );
}

#[test]
fn read_only_pool_route_keeps_proof_links_and_omits_review_sections() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    let book = root.join("legacy");
    fs::create_dir_all(book.join("pool/analysis")).unwrap();
    fs::create_dir_all(book.join("route/intro")).unwrap();
    fs::write(book.join("route/intro/route.yaml"), "sections:\n- key: limits\n  title: Limits\n  items: [{card: bound, proof: later}, {subsection: Proofs}, proof-bound, {proof_of: bound}]\n").unwrap();
    fs::write(book.join("pool/analysis/bound.md"), "---\r\nid: bound\r\nkind: theorem\r\nsources: [{id: sample, page: 5}]\r\n---\r\n## 本文\r\n\r\nA bound.\r\n## メモ\r\n<!-- unresolved review -->\r\n").unwrap();
    fs::write(book.join("pool/analysis/proof-bound.md"), "---\nid: proof-bound\nkind: proof\nproves: bound\n---\n## 証明\nBy induction.\n## Review\nreview notes\n").unwrap();
    let before = snapshot(root);
    let structure = json(root, &["book", "structure", "legacy", "--route", "intro"]);
    assert_eq!(
        structure["sections"][0]["cards"],
        serde_json::json!(["bound", "proof-bound"])
    );
    assert_eq!(
        structure["layout"]["sections"][0]["items"][0]["proof"],
        "later"
    );
    let result = json(
        root,
        &[
            "book",
            "excerpt",
            "legacy",
            "--route",
            "intro",
            "--section",
            "limits",
        ],
    );
    let cards = &result["cards"];
    assert_eq!(result["route"], "intro");
    assert_eq!(cards[0]["sources"][0]["page"], 5);
    assert_eq!(cards[0]["parts"][0]["first_line"], 8);
    assert_eq!(cards[0]["parts"][0]["text"], "A bound.");
    assert_eq!(cards[1]["proves"], "bound");
    assert_eq!(cards[1]["parts"][0]["part"], "proof");
    assert_eq!(cards[1]["parts"][0]["text"], "By induction.");
    assert!(!result.to_string().contains("review"));
    for route in ["../intro", "other", ""] {
        assert!(
            !cli(root, &["book", "structure", "legacy", "--route", route])
                .status
                .success()
        );
    }
    assert_eq!(snapshot(root), before);
}

#[test]
fn old_outline_uses_card_ids_and_protects_existing_structure_output() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("templates/book", &root.join("book"));
    let path = "book/structure.yaml";
    fs::write(root.join(path), "sections:\n- key: delayed\n  title: Later proofs\n  items: [{proof_of: ch1-thm-example}, {card: ch1-def-example, proof: omit}]\n").unwrap();
    let data = json(root, &["book", "excerpt", "book", "--section", "delayed"]);
    assert_eq!(data["cards"][0]["id"], "ch1-thm-example");
    assert_eq!(data["cards"][1]["id"], "ch1-def-example");
    let outline = ok(root, &["book", "structure", "book"]);
    ok(
        root,
        &["book", "structure", "book", "--out", "outline.json"],
    );
    assert_eq!(fs::read(root.join("outline.json")).unwrap(), outline);
    let before = snapshot(root);
    assert!(!cli(root, &["book", "structure", "book", "--out", path])
        .status
        .success());
    assert_eq!(snapshot(root), before);
}

#[test]
fn included_routes_expand_once_and_resolve_aliases_without_changing_ownership() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    let book = root.join("legacy");
    for (route, includes, items) in [
        ("base", "[]", "[old, theorem]"),
        ("left", "[base]", "[bridge]"),
        ("right", "[base]", "[{proof_of: old}]"),
        ("main", "[left, right]", "[{card: old, proof: later}]"),
    ] {
        let folder = book.join("route").join(route);
        fs::create_dir_all(folder.join("cards")).unwrap();
        fs::write(folder.join("route.yaml"), format!(
            "# Preserve outline comments\nincludes: {includes}\nsections:\n- key: start\n  title: {route}\n  items: {items}\n"
        )).unwrap();
    }
    fs::create_dir_all(book.join("pool")).unwrap();
    fs::write(book.join("pool/theorem.md"), "---\nid: theorem\nkind: theorem\naliases: [old]\nowner_route: base  # keep\n---\n## 本文\nStatement.\n## Review\nNot part of an excerpt.\n").unwrap();
    fs::write(
        book.join("route/left/cards/bridge.md"),
        "---\nid: bridge\nkind: bridge\n---\n## 本文\nBridge.\n",
    )
    .unwrap();
    fs::create_dir_all(book.join("route/wrapper")).unwrap();
    fs::write(book.join("route/wrapper/route.yaml"), "includes: [main]\n").unwrap();
    let original = snapshot(root);
    let layout = json(root, &["book", "structure", "legacy", "--route", "main"]);
    assert_eq!(
        layout["route_order"],
        serde_json::json!(["base", "left", "right", "main"])
    );
    let wrapper = json(root, &["book", "structure", "legacy", "--route", "wrapper"]);
    assert_eq!(wrapper["sections"], layout["sections"]);
    assert_eq!(layout["layout"]["sections"][0]["items"][0]["card"], "old");
    assert_eq!(
        layout["sections"][0]["cards"],
        serde_json::json!(["theorem"])
    );
    assert_eq!(
        layout["sections"][2]["cards"],
        serde_json::json!(["theorem"])
    );
    assert_eq!(layout["sections"][3]["key"], "start-4");
    let excerpt = [
        "book", "excerpt", "legacy", "--route", "main", "--card", "old",
    ];
    let card = &json(root, &excerpt)["cards"][0];
    assert_eq!(card["id"], "theorem");
    assert_eq!(card["aliases"], serde_json::json!(["old"]));
    assert_eq!(card["owner_route"], "base");
    assert_eq!(card["parts"][0]["text"], "Statement.");
    let section = json(
        root,
        &[
            "book",
            "excerpt",
            "legacy",
            "--route",
            "main",
            "--section",
            "start-2",
        ],
    );
    assert_eq!(
        section["cards"][0]["parts"][0]["path"],
        "legacy/route/left/cards/bridge.md"
    );
    for args in [
        &[
            "book",
            "structure",
            "legacy",
            "--route",
            "main",
            "--out",
            "legacy/route/main/route.yaml",
        ][..],
        &[
            "book", "excerpt", "legacy", "--route", "main", "--card", "old", "--owner", "main",
        ],
        &["book", "sync", "legacy", "--route", "main"],
    ] {
        assert!(!cli(root, args).status.success());
    }
    assert_eq!(snapshot(root), original);
}

#[test]
fn ambiguous_aliases_invalid_includes_and_cycles_fail_before_export() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    let book = root.join("legacy");
    fs::create_dir_all(book.join("route/main")).unwrap();
    fs::create_dir_all(book.join("pool")).unwrap();
    fs::write(
        book.join("pool/a.md"),
        "---\nid: a\naliases: [old]\n---\nOriginal\n",
    )
    .unwrap();
    for (includes, alias) in [
        ("[main]", "other"),
        ("[missing]", "other"),
        ("[../outside]", "other"),
        ("oops", "other"),
        ("[]", "old"),
        ("[]", "a"),
    ] {
        fs::write(
            book.join("route/main/route.yaml"),
            format!("includes: {includes}\nsections: []\n"),
        )
        .unwrap();
        fs::write(
            book.join("pool/b.md"),
            format!("---\nid: b\naliases: [{alias}]\n---\nOther\n"),
        )
        .unwrap();
        let before = snapshot(root);
        let result = cli(
            root,
            &[
                "book",
                "excerpt",
                "legacy",
                "--route",
                "main",
                "--card",
                "old",
                "--out",
                "result.json",
            ],
        );
        assert!(!result.status.success(), "{includes} {alias}");
        assert_eq!(snapshot(root), before);
    }
}

#[test]
fn imported_pool_edit_is_revision_checked_and_preserves_reviews_and_proof_owner() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    let old = root.join("old");
    for name in ["first", "second"] {
        let route = old.join("route").join(name);
        fs::create_dir_all(route.join("card")).unwrap();
        fs::write(
            route.join("route.yaml"),
            "# Review comment\nsections:\n- id: chapter\n  title: Title\n  items: [lemma, glue]\n",
        )
        .unwrap();
    }
    // The legacy fingerprint is SHA256("A2\nunclassified\nbody:Original result.")[:8].
    fs::write(
        old.join("route/first/card/glue.md"),
        "---\nid: glue\nkind: B1\nanchors: {lemma: 6d7710f7}\n---\n## 本文\nBridge\n",
    )
    .unwrap();
    fs::create_dir_all(old.join("pool/math")).unwrap();
    let path = old.join("pool/math/lemma.md");
    let original="---\nid: lemma\nkind: A2\nvariant: unclassified\nlegacy: true\naliases: [lem:orig]\nowner_route: first  # keep\n---\n## 本文\n\nOriginal result.\n\n## Review\nDo not overwrite.\n".replace('\n',"\r\n");
    fs::write(&path, &original).unwrap();
    let proof = old.join("pool/math/proof-lemma.md");
    fs::write(&proof,"---\nid: proof-lemma\nkind: A3\nlegacy: true\nowner: true\nproves: lemma\n---\n## 本文\nProof.\n").unwrap();
    let proof_before = fs::read(&proof).unwrap();
    let inspect = [
        "book", "excerpt", "old", "--route", "first", "--card", "lem:orig",
    ];
    let result = json(root, &inspect);
    let revision = result["cards"][0]["revision"].as_str().unwrap();
    assert_eq!(
        revision,
        format!("{:x}", Sha256::digest(original.as_bytes()))
    );
    let check = ["book", "sync", "old", "--route", "first"];
    assert_eq!(json(root, &check)["fingerprints"]["lemma"], "6d7710f7");
    let copy = [
        "book",
        "save",
        "old",
        "--route",
        "first",
        "--out",
        "copy.yaml",
    ];
    ok(root, &copy);
    assert!(!cli(root, &copy).status.success());
    assert_eq!(
        fs::read(old.join("route/first/route.yaml")).unwrap(),
        fs::read(root.join("copy.yaml")).unwrap()
    );
    let change = |owner: &str| {
        cli(
            root,
            &[
                "book",
                "set-owner",
                "old",
                "--route",
                "first",
                "--card",
                "lemma",
                "--revision",
                revision,
                "--owner",
                owner,
            ],
        )
    };
    assert!(!change("../escape").status.success());
    assert!(change("second").status.success());
    assert!(!change("first").status.success());
    let next = original.replace("owner_route: first", "owner_route: second");
    assert_eq!(fs::read_to_string(&path).unwrap(), next);
    let result = json(root, &inspect);
    let current = result["cards"][0]["revision"].as_str().unwrap();
    let save = |rev: &str| {
        cli(
            root,
            &[
                "book",
                "save",
                "old",
                "--route",
                "first",
                "--card",
                "lemma",
                "--revision",
                rev,
                "--from",
                "draft.txt",
            ],
        )
    };
    fs::write(root.join("draft.txt"), "## Review\nReplace").unwrap();
    assert!(!save(current).status.success());
    fs::write(root.join("draft.txt"), "Revised\nresult.\n").unwrap();
    assert!(!save(revision).status.success());
    assert!(save(current).status.success());
    assert!(!save(current).status.success());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        next.replace("Original result.", "Revised\r\nresult.")
    );
    assert_eq!(fs::read(proof).unwrap(), proof_before);
    let sync = cli(root, &check);
    assert!(!sync.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&sync.stdout).unwrap()["findings"][0]["status"],
        "stale"
    );
    #[cfg(unix)]
    {
        let result = json(root, &inspect);
        let current = result["cards"][0]["revision"].as_str().unwrap();
        fs::hard_link(&path, root.join("review.md")).unwrap();
        assert!(!save(current).status.success());
    }
}

fn lesson_book(root: &Path) {
    let deck = root.join("legacy");
    fs::create_dir_all(deck.join("route/intro")).unwrap();
    fs::create_dir_all(deck.join("pool")).unwrap();
    fs::write(deck.join("route/intro/route.yaml"), "sections:\n- key: main\n  items: [proof, old-id, demo]\n- key: basics\n  items: [def, other]\n").unwrap();
    for (id, fields, body) in [
        (
            "claim",
            "kind: A2\naliases: [old-id]\nrequires: [old-def]",
            "## 仮定\nInput.\n## 結論\nResult.\n## 量化子\nAll.",
        ),
        (
            "proof",
            "kind: A3\nproves: old-id\nrequires: [demo]",
            "## Plan\nPlan.\n## Proof technique\nPrivate.\n## Steps\nBy [by: old-def].",
        ),
        (
            "demo",
            "kind: A4\nillustrates: claim",
            "## 設定\nExample.\n## 確認\nWorks.",
        ),
        (
            "def",
            "kind: A1\naliases: [old-def]",
            "## Definition\nDefinition.",
        ),
        (
            "other",
            "kind: A6",
            "## 規約\nConvention.\n## 適用範囲\nScope.",
        ),
    ] {
        fs::write(deck.join(format!("pool/{id}.md")), format!("---\nid: {id}\ntitle: {id}\n{fields}\n---\n{body}\n## Review\nPrivate. [[secret]]\n")).unwrap();
    }
}

#[test]
fn focused_lesson_orders_dependencies_and_pins_decisions_without_review_credit() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    lesson_book(root);
    let args = [
        "book",
        "plan-lesson",
        "legacy",
        "--route",
        "intro",
        "--goal",
        "old-id",
    ];
    let before = snapshot(root);
    let candidate = json(root, &args);
    assert_eq!(candidate["goals"], serde_json::json!(["claim"]));
    assert_eq!(
        candidate["order"],
        serde_json::json!(["demo", "def", "claim", "proof"])
    );
    assert_eq!(
        candidate["core"],
        serde_json::json!(["demo", "claim", "proof"])
    );
    assert_eq!(candidate["boundary"]["def"]["claim"][0], "requires");
    assert_eq!(candidate["boundary"]["def"]["proof"][0], "by");
    assert_eq!(candidate["status"], "candidate");
    let run = |extra: &[&str]| cli(root, &[args.as_slice(), extra].concat());
    let included: Value = serde_json::from_slice(&run(&["--include", "old-def"]).stdout).unwrap();
    assert_eq!(included["core"], candidate["order"]);
    assert_eq!(included["boundary"], serde_json::json!({}));
    for pair in [
        ["--goal", "claim"],
        ["--include", "other"],
        ["--goal", "missing"],
        ["--include", "claim"],
    ] {
        assert!(!run(&pair).status.success());
    }
    assert_eq!(before, snapshot(root));
    let decisions = r#"{"level":"standalone","outcome":"Know the result","bridges":{"def":{"mode":"assume","text":"Definition","check":"State it"}}}"#;
    let file = root.join("choices.json");
    fs::write(&file, decisions).unwrap();
    assert!(!run(&["--decisions", "choices.json"]).status.success());
    fs::write(&file, decisions.replace("standalone", "assumed")).unwrap();
    assert!(run(&["--decisions", "choices.json", "--out", "plan.json"])
        .status
        .success());
    let verify = ["--decisions", "choices.json", "--verify", "plan.json"];
    assert!(run(&verify).status.success());
    let path = root.join("legacy/pool/def.md");
    fs::write(
        &path,
        fs::read_to_string(&path)
            .unwrap()
            .replace("Definition.", "New definition."),
    )
    .unwrap();
    assert!(!run(&verify).status.success());
}

#[test]
fn preflight_and_split_preserve_public_ranges_and_diff_only_reading_content() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    lesson_book(root);
    let snapshot_before = snapshot(&root.join("legacy"));
    let prior = json(root, &["book", "preflight", "legacy", "--route", "intro"]);
    assert_eq!(prior["ok"], true);
    let split = [
        "book",
        "split-reader",
        "legacy",
        "--route",
        "intro",
        "--out",
        "copy",
    ];
    let summary = json(root, &split);
    assert_eq!(summary["sha256"], prior["sha256"]);
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("copy/manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["files"].as_array().unwrap().len(), 2);
    let bytes = fs::read(root.join("copy/section-0001.json")).unwrap();
    assert_eq!(
        manifest["files"][0]["sha256"],
        format!("{:x}", Sha256::digest(&bytes))
    );
    let section: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(section["cards"][0]["parts"][1]["part"], "steps");
    assert_eq!(section["cards"][0]["parts"][1]["first_line"], 13);
    assert!(!section.to_string().contains("Private."));
    assert!(!cli(root, &split).status.success());
    assert_eq!(snapshot_before, snapshot(&root.join("legacy")));
    let compare = [
        "book",
        "compare-readers",
        "legacy",
        "--route",
        "intro",
        "--prior",
        "copy/manifest.json",
    ];
    let path = root.join("legacy/pool/claim.md");
    let change = |before: &str, after: &str| {
        fs::write(
            &path,
            fs::read_to_string(&path).unwrap().replace(before, after),
        )
        .unwrap()
    };
    change("Private.", "Other review.");
    assert_eq!(json(root, &compare)["changed"], serde_json::json!([]));
    change("Result.", "New result.");
    assert_eq!(
        json(root, &compare)["changed"],
        serde_json::json!(["claim"])
    );
    let outline = root.join("legacy/route/intro/route.yaml");
    fs::write(
        &outline,
        fs::read_to_string(&outline)
            .unwrap()
            .replace("def, other", "other, def"),
    )
    .unwrap();
    assert_eq!(
        json(root, &compare)["moved"],
        serde_json::json!(["def", "other"])
    );
    change("old-def", "unplaced");
    let failure = cli(root, &["book", "preflight", "legacy", "--route", "intro"]);
    assert_eq!(failure.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failure.stdout).contains("unplaced"));
    assert!(!cli(root, &compare).status.success());
    change("unplaced", "proof");
    let cycle = cli(
        root,
        &[
            "book",
            "plan-lesson",
            "legacy",
            "--route",
            "intro",
            "--goal",
            "old-id",
        ],
    );
    assert!(!cycle.status.success());
    assert!(String::from_utf8_lossy(&cycle.stderr).contains("cyclic prerequisites"));
}

#[test]
fn blank_inline_proof_needs_a_placed_proof_before_splitting() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    lesson_book(root);
    let route = root.join("legacy/route/intro/route.yaml");
    let claim = root.join("legacy/pool/claim.md");
    let blank =
        "---\nid: claim\nkind: A2\naliases: [old-id]\n---\n## 本文\nResult.\n## 証明\n   \n";
    fs::write(&route, "sections:\n- key: main\n  items: [claim]\n").unwrap();
    fs::write(&claim, blank).unwrap();
    let preflight = ["book", "preflight", "legacy", "--route", "intro"];
    let result = cli(root, &preflight);
    assert_eq!(result.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["findings"]["claim"][0], "no proof in reader");
    let split = [
        "book",
        "split-reader",
        "legacy",
        "--route",
        "intro",
        "--out",
        "copy",
    ];
    assert!(!cli(root, &split).status.success());
    assert!(!root.join("copy").exists());
    fs::write(&claim, format!("{blank}By definition.\n")).unwrap();
    assert_eq!(json(root, &preflight)["ok"], true);
    fs::write(&claim, blank).unwrap();
    fs::write(
        &route,
        "sections:\n- key: main\n  items: [def, claim, demo, proof]\n",
    )
    .unwrap();
    assert_eq!(json(root, &preflight)["ok"], true);
}

#[test]
fn native_lesson_uses_requires_and_explicit_card_references() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("templates/book", &root.join("book"));
    let plan = json(
        root,
        &["book", "plan-lesson", "book", "--goal", "ch1-thm-example"],
    );
    assert_eq!(
        plan["order"],
        serde_json::json!(["ch1-def-example", "ch1-thm-example"])
    );
    assert_eq!(
        plan["boundary"]["ch1-def-example"]["ch1-thm-example"],
        serde_json::json!(["ref", "requires"])
    );
    let saved = ["book", "preflight", "book", "--out", "before.json"];
    ok(root, &saved);
    assert!(!cli(root, &saved).status.success());
    let comparison = json(
        root,
        &["book", "compare-readers", "book", "--prior", "before.json"],
    );
    assert_eq!(comparison["sha256"], comparison["prior"]);
}

#[test]
fn truth_tables_check_all_rows_aliases_and_explicit_witnesses() {
    let tmp = tempfile::tempdir_in(".").unwrap();
    let root = tmp.path();
    copy_layout("templates/book", &root.join("book"));
    let path = root.join("book/cards/expl/ch1-intro.md");
    let text = r#"---
id: ch1-intro
---
## Statement
\begin{array}{cc|cc}
p&q&p\to q&\neg(p\land q)\\\hline
T&T&T&F\\
T&F&F&T\\
F&T&T&T\\
F&F&\mathrm{T}&T
\end{array}
\begin{array}{c|c}
p&A\\
T&F
\end{array}
## Notes
\begin{array}{unsupported}
"#;
    fs::write(&path, text).unwrap();
    fs::write(root.join("aliases.json"), r#"{"2":{"A":"¬p"}}"#).unwrap();
    let args = [
        "book",
        "check-truth-tables",
        "book",
        "--card",
        "ch1-intro",
        "--count",
        "2",
        "--aliases",
        "aliases.json",
        "--witness",
        "2=F",
    ];
    let before = snapshot(root);
    let result = json(root, &args);
    assert_eq!(result["tables"][0]["rows"], 4);
    assert_eq!(result["tables"][0]["outputs"], 8);
    assert_eq!(result["tables"][1]["witness"], "F");
    assert!(!cli(root, &args[..9]).status.success());
    assert_eq!(before, snapshot(root));
    for (from, to) in [
        ("T&T&T&F", "T&T&F&F"),
        ("T&F&F&T", "T&T&T&F"),
        ("T&F&F&T", ""),
        ("p\\to q", "p→q→p"),
        ("T&F\n", "T&T\n"),
    ] {
        fs::write(&path, text.replace(from, to)).unwrap();
        assert!(!cli(root, &args).status.success(), "{from} -> {to}");
    }
}
