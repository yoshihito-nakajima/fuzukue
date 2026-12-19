//! Editable Method cards and local review records for opt-in routes.

mod graph;
mod layout;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::json;
use serde_yaml::Mapping;

use super::{hash, parse_card_source, reader, Args, Root, Spec, Yaml, ID};
pub(super) use graph::range_fingerprints;
pub(super) use graph::Graph;

const EDIT_LIMIT: u64 = 16 * 1024 * 1024;
const ROLES: &[(&str, &str)] = &[
    ("purpose", "ask"),
    ("assumption", "claim"),
    ("claim", "claim"),
    ("proof", "step"),
    ("computation", "step"),
    ("evidence", "claim"),
    ("source", "source"),
    ("run", "run"),
];

pub(super) fn enabled(data: &Yaml) -> bool {
    data["authoring"].as_u64() == Some(1)
}

pub(super) fn role(card: &super::Card) -> Option<&str> {
    card.get("method_role").as_str()
}

pub(super) fn requires_run_approval(root: &Root, card: &super::Card) -> bool {
    if role(card) == Some("run") {
        return true;
    }
    let Ok(relative) = card.path.strip_prefix(&root.path) else {
        return false;
    };
    let mut parts = relative.iter();
    parts.next().is_some_and(|part| part == "route")
        && parts
            .next()
            .and_then(|route| route.to_str())
            .and_then(|route| root.routes.get(route))
            .is_some_and(enabled)
}

pub(super) fn apply_layout(root: &Path, name: &str, route: &mut Yaml) -> Option<String> {
    if !enabled(route) {
        return None;
    }
    match layout::load(root, name, route) {
        Ok(layout) => {
            layout.apply(route);
            layout.diagnostic
        }
        Err(error) => Some(format!("METHOD-ORDER {name}: {error:#}")),
    }
}

pub(super) fn spec(command: &str) -> Option<Spec> {
    let spec = match command {
        "scaffold" => Spec::new(
            "--route NAME --purpose PURPOSE [--title TITLE]",
            0,
            0,
            &["--route", "--purpose", "--title"],
            &[],
        ),
        "verify" => Spec::new(
            "--route NAME [--focus NODE]",
            0,
            0,
            &["--route", "--focus"],
            &[],
        ),
        "inspect" => Spec::new("NODE --route NAME", 1, 1, &["--route"], &[]),
        "save-edit" => Spec::new(
            "NODE --route NAME --revision SHA256 < SOURCE",
            1,
            1,
            &["--route", "--revision"],
            &[],
        ),
        "reorder" => Spec::new(
            "--route NAME --revision SHA256 < ORDER.json",
            0,
            0,
            &["--route", "--revision"],
            &[],
        ),
        "review" => Spec::new(
            "NODE... --route NAME --revision SHA256",
            1,
            usize::MAX,
            &["--route", "--revision"],
            &[],
        ),
        _ => return None,
    };
    Some(spec.requiring("--route"))
}

pub(super) fn command(command: &str, path: &Path, args: &Args<'_>) -> Result<i32> {
    let route = args.get("--route").expect("required route");
    ensure!(ID.is_match(route), "METHOD-AUTHORING: invalid route name");
    let expected = || {
        args.get("--revision")
            .context("METHOD-REVISION: --revision is required")
    };
    let input = matches!(command, "save-edit" | "reorder")
        .then(stdin)
        .transpose()?;
    let path = path.canonicalize()?;
    let _lock = if matches!(command, "scaffold" | "save-edit" | "reorder" | "review") {
        Some(lock(&path)?)
    } else {
        None
    };
    let root = reader::load_local(&path)?;
    ensure!(root.errors.is_empty(), "{}", root.errors.join("\n"));
    if command == "scaffold" {
        return scaffold(&root, route, args);
    }
    let data = root
        .routes
        .get(route)
        .context("METHOD-AUTHORING: missing route")?;
    ensure!(
        enabled(data),
        "METHOD-AUTHORING: route must declare authoring: 1"
    );
    if command == "reorder" {
        let layout = read_layout(&root, route)?;
        let changed = layout.save(
            expected()?,
            serde_json::from_str(input.as_deref().unwrap_or_default())?,
        )?;
        print(&json!({"changed": changed, "layout": read_layout(&root, route)?}))?;
        return Ok(0);
    }
    let mut graph = Graph::load(&root, route)?;
    match command {
        "verify" => {
            print(&graph.report(read_layout(&root, route)?, args.get("--focus"))?)?;
            Ok(i32::from(graph.has_errors()))
        }
        "inspect" => {
            print(&edit_source(&root, &graph, args.pos[0], None)?)?;
            Ok(0)
        }
        "save-edit" => {
            let draft = input.as_deref().unwrap_or_default();
            print(&edit_source(
                &root,
                &graph,
                args.pos[0],
                Some((expected()?, draft)),
            )?)?;
            Ok(0)
        }
        "review" => {
            print(&graph.review(&args.pos, expected()?)?)?;
            Ok(0)
        }
        _ => unreachable!(),
    }
}

fn read_layout(root: &Root, name: &str) -> Result<layout::Layout> {
    let path = scoped(&root.path, &format!("route/{name}/route.yaml"))?;
    let declared = super::legacy_harness_yaml(&text(&path, EDIT_LIMIT)?)?;
    layout::load(&root.path, name, &declared)
}

fn edit_source(
    root: &Root,
    graph: &Graph,
    key: &str,
    edit: Option<(&str, &str)>,
) -> Result<serde_json::Value> {
    let node = graph.node(key)?;
    let relative = node
        .path
        .as_deref()
        .context("METHOD-EDIT: repair the source binding first")?;
    let path = scoped(&root.path, relative)?;
    let content = text(&path, EDIT_LIMIT)?;
    let current = revision(&(key, relative, &content))?;
    if let Some((expected, draft)) = edit {
        expect_revision(expected, &current)?;
        if let Some(id) = key.strip_prefix("card:") {
            let (meta, _) =
                parse_card_source(draft).context("METHOD-EDIT: invalid card front matter")?;
            let card = root.card(id).context("METHOD-EDIT: missing card")?;
            for field in ["id", "kind", "method_role"] {
                ensure!(
                    meta.get(field).unwrap_or(&Yaml::Null) == card.get(field),
                    "METHOD-EDIT: {field} must stay unchanged"
                );
            }
        } else {
            ensure!(
                editable_source(relative),
                "METHOD-EDIT: source resolves to a reserved Method path"
            );
        }
        let changed = write(&path, draft)?;
        return Ok(
            json!({"node": key, "path": relative, "changed": changed, "revision": revision(&(key, relative, draft))?}),
        );
    }
    Ok(
        json!({"node": key, "path": relative, "content": content, "revision": current,
        "editable": key.starts_with("card:") || editable_source(relative)}),
    )
}

fn editable_source(relative: &str) -> bool {
    let mut parts = relative.split('/');
    match parts.next() {
        Some("route") => {
            parts.next().is_some() && parts.next() == Some("source") && parts.next().is_some()
        }
        Some("harness.toml" | "runs" | "out" | "pool" | "src") => false,
        Some(name) => !name.starts_with('.'),
        None => false,
    }
}

fn scaffold(root: &Root, route: &str, args: &Args<'_>) -> Result<i32> {
    let purpose = args
        .get("--purpose")
        .context("METHOD-SCAFFOLD: --purpose is required")?
        .trim();
    let title = args.get("--title").unwrap_or(purpose).trim();
    ensure!(
        !purpose.is_empty() && !title.is_empty(),
        "METHOD-SCAFFOLD: purpose and title must have text"
    );
    let target = scoped(&root.path, &format!("route/{route}"))?;
    ensure!(!target.exists(), "METHOD-SCAFFOLD: route already exists");
    let id = |role| format!("{route}-{role}");
    for &(role, _) in ROLES {
        ensure!(
            root.card(&id(role)).is_none(),
            "METHOD-SCAFFOLD: card {} already exists",
            id(role)
        );
    }
    let routes = target.parent().context("Method route parent")?;
    fs::create_dir_all(routes)?;
    let stage = tempfile::Builder::new()
        .prefix(".method-scaffold-")
        .tempdir_in(&root.path)?;
    fs::create_dir(stage.path().join("card"))?;
    fs::create_dir(stage.path().join("source"))?;
    let cards = [
        (
            "purpose",
            "Purpose",
            "問い",
            purpose,
            json!({"answered_by": [id("claim")]}),
        ),
        (
            "assumption",
            "Assumption",
            "内容",
            "State the assumptions and their scope.",
            json!({}),
        ),
        (
            "claim",
            "Claim",
            "内容",
            "State the claim and what would count as support.",
            json!({"requires": [id("proof")], "evidence": [id("evidence")]}),
        ),
        (
            "proof",
            "Proof step",
            "説明",
            "Explain the inference from the stated assumption.",
            json!({"requires": [id("assumption")], "realizes": [id("claim")]}),
        ),
        (
            "computation",
            "Computational step",
            "説明",
            "Explain what the computation checks and its expected result.",
            json!({
                "requires": [id("assumption")], "realizes": [id("claim")],
                "ranges": [{"id": "example", "src": id("source"), "file": "example.txt", "lines": [1, 1], "language": "text"}]
            }),
        ),
        (
            "source",
            "Source",
            "書誌",
            "Local draft source. Record the edition and provenance of any replacement.",
            json!({
                "edition": "local-draft", "code_root": format!("route/{route}/source")
            }),
        ),
        (
            "run",
            "Run",
            "内容",
            "Set command and declared inputs, then preview and explicitly approve a run.",
            json!({
                "src": id("source"), "files": ["example.txt"], "requires": [id("computation")]
            }),
        ),
        (
            "evidence",
            "Evidence",
            "内容",
            "Record how the saved run result supports or challenges the claim.",
            json!({"requires": [id("run")]}),
        ),
    ];
    for (role, title, heading, body, fields) in cards {
        let kind = ROLES
            .iter()
            .find(|(name, _)| *name == role)
            .expect("scaffold role")
            .1;
        let mut meta: Mapping = serde_yaml::to_value(json!({
            "id": id(role), "kind": kind, "title": title, "origin": "reader",
            "status": "stated", "method_role": role
        }))?
        .as_mapping()
        .cloned()
        .expect("card metadata");
        meta.extend(
            serde_yaml::to_value(fields)?
                .as_mapping()
                .cloned()
                .expect("extra metadata"),
        );
        let text = format!(
            "---\n{}---\n\n## {heading}\n{body}\n",
            serde_yaml::to_string(&meta)?
        );
        fs::write(
            stage.path().join("card").join(format!("{}.md", id(role))),
            text,
        )?;
    }
    fs::write(
        stage.path().join("source/example.txt"),
        "Replace this line with a local computation or example.\n",
    )?;
    let declared = json!({
        "authoring": 1, "title": title, "order": "free", "sections": [
            {"title": "Purpose and claim", "items": [id("purpose"), id("claim"), id("assumption")]},
            {"title": "Proof and computation", "items": [id("proof"), id("computation"), id("source")]},
            {"title": "Run and evidence", "items": [id("run"), id("evidence")]}
        ]
    });
    fs::write(
        stage.path().join("route.yaml"),
        serde_yaml::to_string(&declared)?,
    )?;
    publish_scaffold(stage.path(), &target)?;
    print(
        &json!({"route": route, "purpose": format!("card:{}", id("purpose")), "path": format!("route/{route}/route.yaml")}),
    )?;
    Ok(0)
}

fn publish_scaffold(stage: &Path, target: &Path) -> Result<()> {
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, stage, CWD, target, RenameFlags::NOREPLACE)
            .context("METHOD-SCAFFOLD: publish new route")
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = (stage, target);
        anyhow::bail!("METHOD-SCAFFOLD: atomic route creation is unavailable on this platform")
    }
}

pub(super) fn lock(root: &Path) -> Result<File> {
    let directory = File::open(root)?;
    rustix::fs::flock(&directory, rustix::fs::FlockOperation::LockExclusive)?;
    Ok(directory)
}

fn scoped(root: &Path, relative: &str) -> Result<PathBuf> {
    ensure!(
        Path::new(relative)
            .components()
            .all(|part| matches!(part, Component::Normal(_))),
        "METHOD-PATH: expected a relative path without traversal: {relative}"
    );
    reader::paths::local(root, root, relative)
}

fn text(path: &Path, limit: u64) -> Result<String> {
    let mut content = String::new();
    ensure!(
        path.is_file(),
        "METHOD-SOURCE: missing file {}",
        path.display()
    );
    File::open(path)?
        .take(limit + 1)
        .read_to_string(&mut content)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        content.len() as u64 <= limit,
        "METHOD-SOURCE: file exceeds {limit} bytes"
    );
    Ok(content)
}

fn stdin() -> Result<String> {
    let mut content = String::new();
    std::io::stdin()
        .take(EDIT_LIMIT + 1)
        .read_to_string(&mut content)?;
    ensure!(
        content.len() as u64 <= EDIT_LIMIT,
        "METHOD-EDIT: input exceeds {EDIT_LIMIT} bytes"
    );
    Ok(content)
}

fn revision(value: &impl Serialize) -> Result<String> {
    Ok(hash(serde_json::to_vec(value)?))
}

fn expect_revision(expected: &str, actual: &str) -> Result<()> {
    ensure!(
        expected == actual,
        "METHOD-CONFLICT: reopen and review revision {actual}"
    );
    Ok(())
}

fn write(path: &Path, contents: &str) -> Result<bool> {
    let previous = path
        .try_exists()?
        .then(|| text(path, EDIT_LIMIT))
        .transpose()?;
    if previous.as_deref() == Some(contents) {
        return Ok(false);
    }
    let mut stage = tempfile::NamedTempFile::new_in(path.parent().context("Method file parent")?)?;
    if previous.is_some() {
        stage
            .as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
    }
    stage.write_all(contents.as_bytes())?;
    stage.as_file().sync_all()?;
    let current = path
        .try_exists()?
        .then(|| text(path, EDIT_LIMIT))
        .transpose()?;
    ensure!(
        previous == current,
        "METHOD-CONFLICT: {} changed while saving",
        path.display()
    );
    if previous.is_some() {
        stage.persist(path)?;
    } else {
        stage.persist_noclobber(path)?;
    }
    Ok(true)
}

fn print(value: &serde_json::Value) -> Result<()> {
    let mut output = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, value)?;
    writeln!(output)?;
    Ok(())
}
