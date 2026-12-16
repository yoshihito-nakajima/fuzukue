//! Explicit typesetting of a trusted Writing deck. The hook, editor and
//! watcher never enter this path. Never interpret a builder from the deck.
use super::{Harness, build, check, editor, hash, hook, html, render, structure::Structure};
use anyhow::{Context, Result, bail, ensure};
use fuzukue_cards::{
    latex_book::Engine,
    tex_build::{self, DirectBuild},
};
use hayro_syntax::Pdf;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_FILE: u64 = 128 * 1024 * 1024;

fn bytes(path: &Path) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_FILE,
        "invalid or oversized typesetting file: {}",
        path.display()
    );
    let mut data = Vec::new();
    fs::File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX_FILE, "oversized typesetting file");
    Ok(data)
}

fn pdf_info(data: Vec<u8>) -> Result<(String, usize)> {
    let digest = hash(&data);
    let pdf = Pdf::new(data).map_err(|_| anyhow::anyhow!("invalid or locked typeset PDF"))?;
    let count = pdf.pages().len();
    ensure!(
        (1..=20_000).contains(&count),
        "invalid typeset PDF page count"
    );
    Ok((digest, count))
}

// A blank PATH must never resolve tools in the project or working directory.
fn invoke(root: &Path, mut command: Command) -> Result<()> {
    let paths = tex_build::search_paths(env::var_os("PATH").as_deref())
        .into_iter()
        .filter(|p| p.is_absolute() && p.canonicalize().is_ok_and(|dir| !dir.starts_with(root)))
        .collect::<Vec<_>>();
    ensure!(!paths.is_empty(), "no external TeX tool directories");
    let program = command.get_program().to_string_lossy().into_owned();
    let mut log = tempfile::tempfile()?;
    let mut child = command
        .env("PATH", env::join_paths(paths)?)
        .env("openout_any", "p")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .spawn()
        .with_context(|| format!("start {program} (TeX Live or MacTeX)"))?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            let start = log.metadata()?.len().saturating_sub(2048);
            log.seek(SeekFrom::Start(start))?;
            let mut tail = Vec::new();
            log.take(2048).read_to_end(&mut tail)?;
            bail!("{program} failed: {}", String::from_utf8_lossy(&tail));
        }
        if started.elapsed() >= Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{program} timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

type Inputs = BTreeMap<PathBuf, String>;

// Account for local figures and included files beyond the configured sources.
// System packages and fonts are local build environment, not manuscript files.
fn dependencies(root: &Path, recorder: &Path) -> Result<Inputs> {
    let mut inputs = Inputs::new();
    for line in String::from_utf8(bytes(recorder)?)?.lines() {
        let Some(name) = line.strip_prefix("INPUT ") else {
            continue;
        };
        let path = root.join(name);
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let relative = relative
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .collect::<PathBuf>();
        let file = editor::scoped(root, &relative)?;
        if !inputs.contains_key(&relative) {
            ensure!(inputs.len() < 4096, "too many local TeX inputs");
            inputs.insert(relative, hash(bytes(&file)?));
        }
    }
    Ok(inputs)
}

fn recheck(root: &Path, inputs: &Inputs, outputs: &hook::Outputs) -> Result<()> {
    ensure!(inputs.len() <= 4096, "too many local TeX inputs");
    for (name, digest) in inputs {
        let path = editor::scoped(root, name)?;
        ensure!(
            !outputs.contains_key(&path)
                && !outputs.keys().any(|p| p
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&path.to_string_lossy())),
            "TeX input overlaps an output: {}",
            name.display()
        );
        ensure!(
            hash(bytes(&path)?) == *digest,
            "local TeX input changed: {}",
            name.display()
        );
    }
    Ok(())
}

struct Compiled {
    _stage: tempfile::TempDir,
    pdf: PathBuf,
    digest: String,
    pages: usize,
    inputs: Inputs,
    passes: usize,
}

fn compile(root: &Path, engine: Engine, tex: &str) -> Result<Compiled> {
    let stage = tempfile::tempdir()?;
    let out = stage.path().canonicalize()?;
    let staged = out.join("draft.tex");
    fs::write(&staged, tex)?;
    let mut build = DirectBuild::new(engine, root, &staged, &out)?;
    let mut passes = 0;
    let mut inputs = Inputs::new();
    loop {
        invoke(root, build.engine_command())?;
        passes += 1;
        let data = bytes(&out.join("draft.log"))?;
        let log = String::from_utf8_lossy(&data);
        for (file, digest) in dependencies(root, &out.join("draft.fls"))? {
            if let Some(previous) = inputs.get(&file) {
                ensure!(
                    previous == &digest,
                    "local TeX input changed between passes"
                );
            } else {
                ensure!(inputs.len() < 4096, "too many local TeX inputs");
                inputs.insert(file, digest);
            }
        }
        if let Some(command) = build.bibliography_command(&log)? {
            invoke(root, command)?;
        }
        if !build.should_rerun(&log) {
            for unresolved in [
                "There were undefined references",
                "There were undefined citations",
                "There were multiply-defined labels",
                "Rerun to get cross-references right",
                "Please (re)run Biber",
                "Please rerun LaTeX",
            ] {
                ensure!(
                    !log.contains(unresolved),
                    "typesetting incomplete: {unresolved}"
                );
            }
            break;
        }
    }
    if let Some(converter) = build.converter_command() {
        invoke(root, converter)?;
    }
    let pdf = out.join("draft.pdf");
    let (digest, pages) = pdf_info(bytes(&pdf)?)?;
    Ok(Compiled {
        _stage: stage,
        pdf,
        digest,
        pages,
        inputs,
        passes,
    })
}

struct Target {
    tex: PathBuf,
    text: String,
    pdf: PathBuf,
    key: String,
    sections: Option<i64>,
    prior: Option<Value>,
}

pub(super) fn run(root: &Path, engine: Option<&str>) -> Result<i32> {
    let engine = engine
        .map(|name| {
            tex_build::engine_hint(name)
                .context("select pdflatex, lualatex, xelatex, platex or uplatex")
        })
        .transpose()?;
    let root = editor::editor_root(Some(root))?;
    let _lock = editor::lock_directory(&root)?;
    let config = editor::scoped(&root, Path::new("harness.toml"))?;
    let initial = fs::read(&config)?;
    let mut h = Harness::load(Some(&root))?;
    ensure!(
        !h.cfg.contains_key("html_index"),
        "shared html_index needs a manual build"
    );
    let settings = h.cfg.get("build").and_then(toml::Value::as_table);
    if let Some(pdf) = settings.and_then(|s| s.get("pdf")) {
        ensure!(
            pdf.as_bool() == Some(true),
            "PDF disabled or invalid [build] pdf"
        );
    }
    let names = build::targets(settings)?;
    ensure!(names.len() <= 32, "too many TeX targets");
    let paper = editor::configured_path(&h, "paper_dir", "paper")?;
    let cards_dir = editor::configured_path(&h, "cards_dir", "cards")?;
    let files = editor::card_paths(&cards_dir)?;
    let protected = hook::sources(&h)?;
    let source = h.source_hash()?;
    let (cards, errors) = h.parse_cards(files, |path| {
        editor::source_text(path).map(|s| editor::normalized(&s))
    })?;
    let structure = Structure::load(&h)?.context("no structure.yaml")?;
    let diagnostics = check::check(&h, &cards, errors, Some(&structure))?;
    ensure!(
        diagnostics.errors.is_empty(),
        "build stopped: {}",
        diagnostics.errors.join("; ")
    );
    let (current, mut outputs) = hook::snapshot(&h, &source)?;
    ensure!(
        current || engine.is_some(),
        "missing or outdated TeX/HTML outputs"
    );
    let mut targets = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, sections) in names {
        let (tex, text) = render::document(&h, &cards, &structure, name, sections)?;
        let pdf = editor::scoped(&paper, &Path::new(name).with_extension("pdf"))?;
        ensure!(
            !protected.contains(&pdf) && seen.insert(pdf.to_string_lossy().to_lowercase()),
            "conflicting PDF target"
        );
        // The historical pdf:{name} stamp contains only the configured
        // command's exit status. Keep its lifecycle separate from ownership.
        let key = format!("typeset:{name}");
        let stamp = editor::scoped(
            &paper,
            Path::new(&format!(".build-stamps/{}.json", hash(&key))),
        )?;
        let prior = if pdf.try_exists()? {
            let record: Value = serde_json::from_slice(
                &fs::read(stamp).context("untracked PDF, review before typesetting")?,
            )?;
            let digest = hash(bytes(&pdf)?);
            ensure!(
                record["output"] == key
                    && record["ok"] == true
                    && record["digest"] == digest
                    && record["path"].as_str() == pdf.strip_prefix(&root)?.to_str(),
                "PDF edited or untracked: {name}"
            );
            outputs.insert(pdf.clone(), Some(digest));
            Some(record)
        } else {
            outputs.insert(pdf.clone(), None);
            None
        };
        if current {
            ensure!(
                outputs.get(&tex).and_then(Option::as_ref) == Some(&hash(&text)),
                "TeX differs from current rendering: {name}"
            );
        }
        targets.push(Target {
            tex,
            text,
            pdf,
            key,
            sections,
            prior,
        });
    }
    ensure!(
        fs::read(config)? == initial && h.source_hash()? == source,
        "writing inputs changed, retry"
    );
    let Some(engine) = engine else {
        let mut verified = Vec::new();
        for target in targets {
            let record = target.prior.context("missing typeset PDF")?;
            let (digest, pages) = pdf_info(bytes(&target.pdf)?)?;
            ensure!(
                record["source"] == source
                    && record["tex"] == hash(&target.text)
                    && record["digest"] == digest
                    && record["pages"] == pages,
                "outdated PDF: {}",
                target.key
            );
            recheck(
                &root,
                &serde_json::from_value(record["inputs"].clone())?,
                &outputs,
            )?;
            verified.push(json!({"path":record["path"],"engine":record["engine"],"pages":pages,"sha256":digest}));
        }
        ensure!(h.source_hash()? == source, "writing inputs changed, retry");
        println!(
            "{}",
            json!({"source":source,"verified":verified,"warnings":diagnostics.warnings})
        );
        return Ok(0);
    };
    // Stage every target before publishing any of them.
    let compiled = targets
        .iter()
        .map(|t| compile(&root, engine, &t.text))
        .collect::<Result<Vec<_>>>()?;
    for result in &compiled {
        recheck(&root, &result.inputs, &outputs)?;
    }
    ensure!(h.source_hash()? == source, "writing inputs changed, retry");
    let (_, mut latest) = hook::snapshot(&h, &source)?;
    // Recheck the entire set before publishing the first TeX, HTML or PDF.
    // Per-file publication checks still guard changes after this point.
    for target in &targets {
        let path = editor::scoped(&root, target.pdf.strip_prefix(&root)?)?;
        let digest = if path.try_exists()? {
            Some(hash(bytes(&path)?))
        } else {
            None
        };
        latest.insert(path, digest);
    }
    ensure!(latest == outputs, "outputs changed during typesetting");
    h.hook_outputs = Some(outputs);
    if !current {
        for t in &targets {
            let name = t
                .tex
                .file_name()
                .context("missing TeX target name")?
                .to_string_lossy();
            h.publish(&t.tex, &format!("tex:{name}"), &t.text, &source, t.sections)?;
        }
        html::viewer(&h, &cards, Vec::new(), Some(&structure), &source)?;
        html::reader(&h, &cards, &structure, &source)?;
    }
    for (t, result) in targets.into_iter().zip(compiled) {
        let data = bytes(&result.pdf)?;
        ensure!(hash(&data) == result.digest, "staged PDF changed");
        hook::publish(&h, h.hook_outputs.as_ref().unwrap(), &t.pdf, &data, &source)?;
        let record = json!({"output":t.key,"path":t.pdf.strip_prefix(&root)?,"ok":true,"source":source,
            "tex":hash(t.text),"digest":result.digest,"pages":result.pages,"inputs":result.inputs,
            "engine":engine.name(),"time":chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()});
        h.save_stamp(&t.key, &record)?;
        println!(
            "{}: {} pages, {} passes, {}",
            t.key, result.pages, result.passes, result.digest
        );
    }
    Ok(0)
}
