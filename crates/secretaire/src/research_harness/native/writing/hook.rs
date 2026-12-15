//! One event batch, one trusted deck. The event selects no builders or roots.
use super::{build, editor, hash, Harness};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_EVENT: u64 = 256 * 1024;

pub(super) fn run(root: Option<&Path>) -> Result<i32> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_EVENT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_EVENT, "writing event too large");
    let event: Value = serde_json::from_slice(&bytes)?;
    ensure!(event.is_object(), "expected a writing event");
    let root = editor::editor_root(root)?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    let base = cwd.join(event["cwd"].as_str().unwrap_or(""));
    let input = &event["tool_input"];
    let paths = event["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .chain([&input["file_path"], &input["notebook_path"]])
        .chain(
            input["edits"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|edit| &edit["file_path"]),
        )
        .filter_map(Value::as_str)
        .map(|path| base.join(path))
        .filter(|path| path.starts_with(&root))
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return Ok(0);
    }

    let _lock = editor::lock_directory(&root)?;
    let config = editor::scoped(&root, Path::new("harness.toml"))?;
    let initial = fs::read(&config)?;
    let mut h = Harness::load(Some(&root))?;
    let cards = editor::configured_path(&h, "cards_dir", "cards")?;
    let mut sources = vec![editor::configured_path(&h, "structure", "structure.yaml")?];
    for (key, default) in [
        ("preamble", ""),
        ("macros", "macros.tex"),
        ("bibliography", ""),
    ] {
        if !h.setting(key, default).is_empty() {
            sources.push(editor::configured_path(&h, key, default)?);
        }
    }
    ensure!(
        !paths.contains(&config),
        "review harness.toml and run build --no-pdf manually"
    );
    if !paths.iter().any(|path| {
        sources.contains(path)
            || (path.extension().is_some_and(|ext| ext == "md")
                && path.parent().and_then(Path::parent) == Some(&cards))
    }) {
        return Ok(0);
    }
    ensure!(
        !h.cfg.contains_key("html_index"),
        "use a manual build for a shared html_index"
    );
    let files = editor::card_paths(&cards)?;
    let source = h.source_hash()?;
    let (current, outputs) = snapshot(&h, &source)?;
    if current {
        return Ok(0);
    }
    h.hook_outputs = Some(outputs);
    let (cards, errors) = h.parse_cards(files, |path| {
        editor::source_text(path).map(|s| editor::normalized(&s))
    })?;
    ensure!(
        source == h.source_hash()? && fs::read(config)? == initial,
        "writing inputs changed, retry"
    );
    let status = build::build(&h, &cards, errors, true, &source)?;
    ensure!(h.source_hash()? == source, "writing inputs changed, retry");
    Ok(status)
}

// Check every destination before touching even the first one. A manual build
// establishes ownership for outputs predating the digest in the stamp.
fn snapshot(h: &Harness, source: &str) -> Result<(bool, Outputs)> {
    let mut baseline = Outputs::new();
    let mut limits = BTreeMap::new();
    let paper = editor::configured_path(h, "paper_dir", "paper")?;
    let html = editor::configured_path(h, "html_out", "html")?;
    let stamps = editor::scoped(&paper, Path::new(".build-stamps"))?;
    let mut outputs = BTreeMap::<String, PathBuf>::new();
    outputs.insert(
        "read".into(),
        editor::scoped(&html, Path::new("read.html"))?,
    );
    outputs.insert(
        "html".into(),
        editor::scoped(&html, Path::new("index.html"))?,
    );
    let config = h.cfg.get("build").and_then(toml::Value::as_table);
    for (name, sections) in build::targets(config)? {
        let path = editor::scoped(&paper, Path::new(name))?;
        let file = path
            .file_name()
            .context("missing output name")?
            .to_string_lossy();
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tex"))
                && !file.eq_ignore_ascii_case("main.tex"),
            "invalid TeX output"
        );
        let key = format!("tex:{file}");
        limits.insert(key.clone(), sections);
        ensure!(
            outputs.insert(key, path).is_none(),
            "duplicate TeX output name"
        );
    }
    let mut current = true;
    for (key, path) in outputs {
        if !path.try_exists()? {
            baseline.insert(path, None);
            current = false;
            continue;
        }
        let stamp = editor::scoped(&stamps, Path::new(&format!("{}.json", hash(&key))))?;
        let stamp: Value = serde_json::from_slice(
            &fs::read(stamp).context("untracked output, review before manual build")?,
        )?;
        ensure!(
            stamp["output"] == key && stamp["digest"] == hash(fs::read(&path)?),
            "output edited or missing digest, review before manual build: {}",
            path.display()
        );
        current &= stamp["source"] == source
            && stamp["sections"] == serde_json::json!(limits.get(&key).copied().flatten());
        baseline.insert(
            path,
            Some(
                stamp["digest"]
                    .as_str()
                    .context("invalid digest")?
                    .to_owned(),
            ),
        );
    }
    Ok((current, baseline))
}

pub(super) type Outputs = BTreeMap<PathBuf, Option<String>>;

pub(super) fn publish(
    h: &Harness,
    baseline: &Outputs,
    path: &Path,
    text: &str,
    source: &str,
) -> Result<()> {
    use std::io::Write;
    let relative = path.strip_prefix(&h.root)?;
    let path = editor::scoped(&h.root, relative)?;
    let expected = baseline.get(&path).context("unexpected hook target")?;
    let directory = path.parent().context("missing output directory")?;
    fs::create_dir_all(directory)?;
    let mut stage = tempfile::NamedTempFile::new_in(directory)?;
    stage.write_all(text.as_bytes())?;
    ensure!(h.source_hash()? == source, "writing inputs changed, retry");
    editor::scoped(&h.root, relative)?;
    if let Some(digest) = expected {
        stage
            .as_file()
            .set_permissions(fs::metadata(&path)?.permissions())?;
        ensure!(
            &hash(fs::read(&path)?) == digest,
            "output changed during build"
        );
        stage.persist(path)?;
    } else {
        stage.persist_noclobber(path)?;
    }
    Ok(())
}
