use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}
fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    write(
        tmp.path(),
        "slides/deck.toml",
        "kind = 'slides'\ntitle = 'Test'\n[slides]\ntheme = 'Madrid'\n",
    );
    write(tmp.path(), "slides/structure.yaml", "sections:\n- title: First\n  frames:\n  - b\n  - {frame: Mixed, cards: [a], tex: extra.tex}\n- title: Second\n  frames:\n  - c\n");
    write(tmp.path(), "slides/extra.tex", "Extra fragment.\n");
    for id in ["a", "b", "c"] {
        write(
            tmp.path(),
            &format!("slides/cards/def/{id}/card.md"),
            &format!("---\nid: {id}\nkind: definition\ntitle: {id}\n---\n"),
        );
        write(
            tmp.path(),
            &format!("slides/cards/def/{id}/statement.tex"),
            &format!("Content {id}.\n"),
        );
    }
    tmp
}
fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"))
        .env("PATH", "")
        .arg("--root")
        .arg(root)
        .arg("slide")
        .args(args)
        .output()
        .unwrap()
}
fn output(result: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    )
}
#[test]
fn anchors_order_and_overwrite() {
    let tmp = fixture();
    let root = tmp.path();
    assert!(!cli(root, &["check", "slides"]).status.success());
    assert!(cli(root, &["anchor", "slides", "--all"]).status.success());
    assert!(cli(root, &["check", "slides"]).status.success());
    let out = cli(root, &["export", "slides", "--out", "deck.tex"]);
    assert!(out.status.success(), "{}", output(&out));
    let tex = fs::read_to_string(root.join("deck.tex")).unwrap();
    let positions: Vec<_> = ["slide-id: b", "slide-id: a", "slide-id: c"]
        .iter()
        .map(|s| tex.find(s).unwrap())
        .collect();
    assert!(positions[0] < positions[1] && positions[1] < positions[2]);
    assert!(tex.contains("Extra fragment."));
    assert!(!cli(root, &["export", "slides", "--out", "deck.tex"])
        .status
        .success());
    assert_eq!(tex, fs::read_to_string(root.join("deck.tex")).unwrap());
}
#[test]
fn stale_and_invalid_paths() {
    let tmp = fixture();
    let root = tmp.path();
    assert!(!cli(root, &["anchor", "slides", "missing"]).status.success());
    assert!(cli(root, &["anchor", "slides", "--all"]).status.success());
    write(root, "slides/cards/def/a/statement.tex", "Changed.\n");
    let check = cli(root, &["check", "slides"]);
    assert!(!check.status.success());
    assert!(output(&check).contains("stale or unanchored a"));
    assert!(!cli(root, &["export", "slides", "--out", "stale.tex"])
        .status
        .success());
    assert!(cli(root, &["anchor", "slides", "a"]).status.success());
    assert!(!cli(root, &["export", "slides", "--out", "../escape.tex"])
        .status
        .success());
    write(
        root,
        "slides/structure.yaml",
        "sections:\n- title: Bad\n  frames:\n  - {frame: Bad, tex: ../../escape.tex}\n",
    );
    assert!(!cli(root, &["check", "slides"]).status.success());
}

#[test]
fn source_ranges_and_fragment_revisions() {
    let tmp = fixture();
    let root = tmp.path();
    write(root, "slides/source.txt", "Original source.\n");
    write(
        root,
        "slides/cards/def/b/card.md",
        "---\nid: b\nkind: definition\ntitle: b\nsource: source.txt:1-1\n---\n",
    );
    assert!(cli(root, &["anchor", "slides", "--all"]).status.success());
    write(root, "slides/source.txt", "Changed source.\n");
    let check = cli(root, &["check", "slides"]);
    assert!(!check.status.success());
    assert!(output(&check).contains("stale or unanchored b"));
    write(root, "slides/extra.tex", "Changed fragment.\n");
    let check = cli(root, &["check", "slides"]);
    assert!(output(&check).contains("stale or unanchored tex:extra.tex"));
    fs::remove_file(root.join("slides/source.txt")).unwrap();
    let check = cli(root, &["check", "slides"]);
    assert!(output(&check).contains("missing source"));
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let destination = to.join(entry.file_name());
        let source = entry.path();
        if source.is_dir() {
            copy_tree(&source, &destination);
        } else {
            fs::copy(&source, destination)
                .unwrap_or_else(|error| panic!("copy sample {}: {error}", source.display()));
        }
    }
}

#[test]
fn levy_sample_namespaced_cards() {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/lab");
    let root = tmp.path();
    for deck in ["slides/levy-talk", "papers/levy-families"] {
        copy_tree(&sample.join(deck), &root.join(deck));
    }
    let anchored = cli(root, &["anchor", "slides/levy-talk", "--all"]);
    assert!(anchored.status.success(), "{}", output(&anchored));
    let exported = cli(root, &["export", "slides/levy-talk", "--out", "slides.tex"]);
    assert!(exported.status.success(), "{}", output(&exported));
    let tex = fs::read_to_string(root.join("slides.tex")).unwrap();
    assert!(tex.contains("slide-id: lf:def-mm-space"));
    assert!(tex.contains("slide-id: tex:motivation.tex"));
    assert!(tex.contains("\\section{球面での例}"));
    assert!(tex.contains("\\end{document}"));
    let mapped = cli(root, &["map", "slides/levy-talk", "--tex", "slides.tex"]);
    assert!(mapped.status.success(), "{}", output(&mapped));
    let frames: Vec<serde_json::Value> = serde_json::from_slice(&mapped.stdout).unwrap();
    assert_eq!(frames.len(), 6);
    assert_eq!(frames[1]["ids"][0], "lf:def-mm-space");
    assert_eq!(frames[3]["ids"].as_array().unwrap().len(), 2);
}

#[test]
fn legacy_items_and_repeated_cards_map_by_occurrence_and_reject_stale_exports() {
    let tmp = fixture();
    let root = tmp.path();
    fs::rename(
        root.join("slides/deck.toml"),
        root.join("slides/harness.toml"),
    )
    .unwrap();
    let outline = "title: Legacy\nsections:\n- title: Start\n  items: [a, {frame: Together, cards: [a, b], tex: extra.tex}]\n- title: Next\n  items: [c]\n";
    write(root, "slides/structure.yaml", outline);
    let fragment = "More.\r\n% \\end{frame} in a comment\r\nLast.";
    write(root, "slides/extra.tex", fragment);
    write(
        root,
        "slides/slide-anchors.json",
        r#"{"revisions":{},"comments":[{"id":"a","note":"Keep"}]}"#,
    );
    assert!(cli(root, &["--help"]).status.success());
    let anchor = cli(root, &["anchor", "slides", "--all"]);
    assert!(anchor.status.success(), "{}", output(&anchor));
    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("slides/slide-anchors.json")).unwrap()).unwrap();
    assert_eq!(stored["comments"][0]["note"], "Keep");
    assert!(cli(root, &["export", "slides", "--out", "talk.tex"])
        .status
        .success());
    let tex = fs::read_to_string(root.join("talk.tex")).unwrap();
    assert!(tex.contains("\\title{Legacy}"));
    let args = ["map", "slides", "--tex", "talk.tex"];
    let result = cli(root, &args);
    assert!(result.status.success(), "{}", output(&result));
    let frames: Vec<serde_json::Value> = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["ids"], serde_json::json!(["a"]));
    assert_eq!(
        frames[1]["ids"],
        serde_json::json!(["a", "b", "tex:extra.tex"])
    );
    let lines: Vec<_> = tex.lines().collect();
    for frame in frames {
        let line = |key: &str| lines[frame[key].as_u64().unwrap() as usize - 1];
        assert!(line("first_line").starts_with("\\begin{frame}[fragile]"));
        assert_eq!(line("synctex_line"), "\\end{frame}");
        assert!(frame.get("pages").is_none());
    }
    assert_eq!(
        fs::read_to_string(root.join("slides/extra.tex")).unwrap(),
        fragment
    );
    assert_eq!(
        fs::read_to_string(root.join("slides/structure.yaml")).unwrap(),
        outline
    );
    write(root, "slides/extra.tex", "An edit.\n");
    assert!(output(&cli(root, &args)).contains("stale or unanchored"));
    assert!(cli(root, &["anchor", "slides", "tex:extra.tex"])
        .status
        .success());
    assert!(output(&cli(root, &args)).contains("outdated slide export"));
    assert_eq!(fs::read_to_string(root.join("talk.tex")).unwrap(), tex);
}

#[cfg(unix)]
#[test]
fn fragile_forward_search_uses_closing_hit_instead_of_previous_page() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = fixture();
    let root = tmp.path();
    assert!(cli(root, &["anchor", "slides", "--all"]).status.success());
    assert!(cli(root, &["export", "slides", "--out", "deck.tex"])
        .status
        .success());
    let tex = fs::read_to_string(root.join("deck.tex")).unwrap();
    let mut script = String::from("#!/bin/sh\ncase \"$3\" in\n");
    let mut page = 1;
    for (i, line) in tex.lines().enumerate() {
        if line == "\\end{frame}" {
            page += 1;
        } else if !line.starts_with("\\begin{frame}[fragile]") {
            continue;
        }
        script.push_str(&format!("{}:1:*) echo Page:{page} ;;\n", i + 1));
    }
    script.push_str("*) exit 1 ;;\nesac\n");
    write(root, "bin/synctex", &script);
    fs::set_permissions(root.join("bin/synctex"), fs::Permissions::from_mode(0o755)).unwrap();
    write(root, "deck.pdf", "synthetic");
    let lookup = || {
        Command::new(env!("CARGO_BIN_EXE_fuzukue-cards"))
            .env("PATH", root.join("bin"))
            .arg("--root")
            .arg(root)
            .args([
                "slide", "map", "slides", "--tex", "deck.tex", "--pdf", "deck.pdf",
            ])
            .output()
            .unwrap()
    };
    let result = lookup();
    assert!(result.status.success(), "{}", output(&result));
    let frames: Vec<serde_json::Value> = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        frames
            .iter()
            .map(|frame| frame["pages"][0].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [2, 3, 4]
    );
    write(root, "bin/synctex", "#!/bin/sh\necho Page:0\n");
    assert!(!lookup().status.success());
    write(root, "bin/synctex", "#!/bin/sh\nexit 0\n");
    assert!(!lookup().status.success());
}
