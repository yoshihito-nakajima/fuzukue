use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

mod batch;
mod bibliography;
mod method;
mod pdf_math;
mod writing;
mod studio;
pub(crate) use method::method_source_card;
pub(crate) use writing::writing_source_card;

pub(super) const USAGE: &str = "Usage: fuzukue-server research-harness <command>\n\
    \x20 studio <writing --root DIR [ID...] | slide --root WORKSPACE TALK/slide-harness.toml> [--port N]\n\
    \x20 read-batch FAMILY --root DIR READ [ARGS] [:: FAMILY --root DIR READ [ARGS] ...]\n\
    \x20 source-reference [--root DIR] KIND FILE [--scope ID] [--id ID] [--excerpt] [--recheck]\n\
    \x20 source-impact [--root DIR] <forward|reverse|recheck|record> [--bind ID=KIND:FILE]...\n\
    \x20 audit-skills [--assets DIR] [--workers DIR [--launcher ABSOLUTE_PATH]]\n\
    \x20 export-worker-skills <new-dir> [--launcher ABSOLUTE_PATH]\n\
    \x20 guide <family> [references/NAME.md]\n\
    \x20 export-skills <new-dir>\n\
    \x20 cards <workspace> <deck>\n\
    \x20 book [--root WORKSPACE] <structure|excerpt|course-structure|save|set-owner|sync|plan-lesson|preflight|compare-readers|split-reader|check-truth-tables|check-fitch|fitch-labels|split-html|reader-progress|import-tex|verify-import|view-truth-rows|review-exposure|omission-evidence|review-ledger|plan-review-batches|trial-check|audit-density|estimate-walk|check-lesson-links|locator-audit|extract-reader>\n\
    \x20 literature [--root DIR] <status|check|compare --json|ledger|fetch|import|screen|record|comments|excerpt|workflow|inhibitor|inhibitor-find|grounding|queue|show|search|diagram|paper|sketch|classification|wording|search-diff|review-input|record-review|impact|closure|fingerprints|export>\n\
    \x20 slide [--root WORKSPACE] <check|anchor|export|map|preview|pdf-math FILE.pdf>\n\
    \x20 method [--root DIR] <init|scaffold|verify|inspect|save-edit|reorder|review|check|status|anchor|set-status|run|html|reader|textbook|list|show|search|new|excerpt|rounds|closure|impact|graph|fingerprints>\n\
    \x20 writing [--root DIR] <init|check|build|hook|watch|fingerprints|render|read|anchor|load|html|exemplar|status|graph|impact|terms|new|inspect|preview-edit|save-edit|save-comments>\n\
    \x20 comment-layer PAGE [--lang TAG] [--out FILE]";

pub(super) fn dispatch(args: &[OsString]) -> i32 {
    match run(args) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("{error:#}");
            1
        }
    }
}

fn run(args: &[OsString]) -> Result<i32> {
    if args.first().is_some_and(|arg| arg == "studio") {
        return studio::run(&args[1..]);
    }
    if args.first().is_some_and(|arg| arg == "read-batch") {
        if args.len() == 2 && args[1] == "--help" {
            println!("{USAGE}");
            return Ok(0);
        }
        return batch::read_batch(&args[1..]);
    }
    let Some(args) = args.iter().map(|arg| arg.to_str()).collect::<Option<Vec<_>>>() else {
        eprintln!("{USAGE}\nArguments must be UTF-8.");
        return Ok(2);
    };
    let group = args[0];
    let mut args = &args[1..];
    let mut root = None;
    if group != "comment-layer" {
        if let Some([value, tail @ ..]) = args.strip_prefix(&["--root"]) {
            root = Some(Path::new(value));
            args = tail;
        } else if let Some(value) = args.first().and_then(|arg| arg.strip_prefix("--root=")) {
            root = Some(Path::new(value));
            args = &args[1..];
        }
    }
    if matches!(args, ["--help" | "-h"]) || args.is_empty() && group != "comment-layer" {
        // Keep the full catalog available via the top-level --help.
        let prefix = format!("  {group} ");
        let line = USAGE.lines().find(|line| line.starts_with(&prefix)).unwrap_or(USAGE);
        println!("Usage: fuzukue-server research-harness {}", line.trim_start());
        match group {
            "source-reference" => println!("{}", crate::source_reference::HELP),
            "source-impact" => println!("{}", crate::source_reference::impact::HELP),
            "book" | "slide" => {
                let help = if group == "book" { fuzukue_cards::book_harness::USAGE } else { fuzukue_cards::slide_harness::USAGE };
                println!("{}", help.replace(&format!("fuzukue-cards [--root WORKSPACE] {group} "),
                    &format!("fuzukue-server research-harness {group} [--root WORKSPACE] ")));
            }
            "writing" => println!("build --no-pdf | build --typeset pdflatex|lualatex|xelatex|uplatex|platex [--incremental] | build --verify-pdf"),
            "literature" => println!("{}\ncomments [--read NAME.md | --save FILE]\nexcerpt [show ID | create ID [ITEM...] | add|drop ID --expected SHA256 ITEM...]\n\
                workflow init NAME [--template reading|trace|review] | workflow list | workflow history NAME (explicit --root DIR)\n\
                workflow plan NAME [--query TEXT] [--also alias=Sibling] [--since SHA256] [--stats]\n\
                workflow decide NAME STEP --basis SHA256 (--keep KEY,... | --none) [--query TEXT] [--also alias=Sibling]\n\
                workflow save NAME --confirm SHA256 [--query TEXT] [--also alias=Sibling] [--since SHA256] [--stats] (save the reviewed plan as local Markdown)\n\
                For inhibitor-find and inhibitor, run fuzukue-server research-harness guide literature references/inhibitor.md\n\
                grounding CLAIM...\nsearch QUERY [--limit N]\nimport SEARCH FILE [--openalex FILE | --crossref FILE | --pubmed FILE | --pmc FILE]\nscreen SEARCH --batch FILE\ndiagram CLAIM... | diagram --map ID [--audit|--svg|--html|--search TEXT|--suggest]\npaper CLAIM...\nsketch --check | sketch TERM [--html]\nclassification [--summary | [--map ID] [--html]]\nwording [--corpus DIR]\nexport [--method NS=PATH] [--writing NS=PATH] [--native-fingerprints [--method-input NS=DIR] | --fingerprints NS=PATH] [--watch]", bibliography::HELP),
            _ => {}
        }
        return Ok(if args.is_empty() { 2 } else { 0 });
    }

    if group == "source-impact" {
        crate::source_reference::impact::cli(
            root.unwrap_or_else(|| Path::new(".")), args, io::stdin().lock(), io::stdout().lock(),
        )?;
        return Ok(0);
    }

    if group == "source-reference" {
        use crate::source_reference::{self, CliOptions};
        let spec = Spec::new(source_reference::HELP, 2, 2, &["--scope", "--id"], &["--excerpt", "--recheck"]);
        let Some(args) = spec.parse(args).map_err(|_| anyhow::anyhow!("invalid source-reference arguments"))? else {
            println!("{}", source_reference::HELP);
            return Ok(0);
        };
        source_reference::cli(CliOptions {
            root: root.unwrap_or_else(|| Path::new(".")),
            kind: args.pos[0],
            path: Path::new(args.pos[1]),
            scope: args.get("--scope"),
            id: args.get("--id"),
            excerpt: args.flags.contains("--excerpt"),
            recheck: args.flags.contains("--recheck"),
        }, io::stdin().lock(), io::stdout().lock())?;
        return Ok(0);
    }

    if matches!(group, "book" | "literature" | "slide") {
        // Mac Dev ships this executable, even when fuzukue-cards is absent.
        // Use the same parsers and protection of sources as that executable.
        if root.is_some_and(|path| path.as_os_str().is_empty() || path.to_string_lossy().starts_with('-')) {
            bail!("--root requires a directory");
        }
        if group == "literature" && args.first() == Some(&"fetch") {
            return bibliography::run(root, &args[1..]);
        }
        let path = root.unwrap_or_else(|| Path::new("."));
        if group == "slide" && args.first() == Some(&"pdf-math") {
            return pdf_math::run(path, &args[1..]);
        }
        let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let ok = match group {
            "book" => fuzukue_cards::book_harness::run(path, &args)?,
            "slide" => fuzukue_cards::slide_harness::run(path, &args)?,
            _ => fuzukue_cards::literature::cli::run_with_resolver(path, root.is_some(), &args, Some(|kind, path, inputs| {
                use fuzukue_cards::literature::index::CorpusKind;
                match kind {
                    CorpusKind::Method => method::local_fingerprints(path, inputs),
                    CorpusKind::Writing => writing::fingerprints(path),
                }
            }))?,
        };
        return Ok(i32::from(!ok));
    }

    let (command, rest) = if group == "comment-layer" {
        ("comment-layer", args)
    } else {
        (args[0], &args[1..])
    };
    let spec = match group {
        "method" => method::spec(command),
        "writing" => writing::spec(command),
        "comment-layer" => Some(Spec::new("PAGE [--lang TAG] [--out FILE]", 1, 1, &["--lang", "--out"], &[])),
        _ => unreachable!(),
    };
    let Some(spec) = spec else {
        eprintln!("{USAGE}\nUnknown {group} command: {command}");
        return Ok(2);
    };
    let prefix = if group == command { group.to_owned() } else { format!("{group} {command}") };
    let usage = format!("Usage: fuzukue-server research-harness {prefix} {}", spec.usage);
    let parsed = match spec.parse(rest) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            println!("{}", usage.trim_end());
            return Ok(0);
        }
        Err(error) => {
            eprintln!("{}\n{error}", usage.trim_end());
            return Ok(2);
        }
    };
    match group {
        "method" => method::run(command, root, &parsed),
        "writing" => writing::run(command, root, &parsed),
        "comment-layer" => {
            let source = Path::new(parsed.pos[0]);
            let output = parsed.get("--out").map(Path::new).unwrap_or(source);
            let html = fuzukue_reading::html::inject_comment_layer(&read(source)?, parsed.get("--lang"));
            if parsed.get("--out").is_some() {
                // An explicit destination is a copy. Do not overwrite review notes.
                create(output, html)?;
            } else {
                fs::write(output, html).with_context(|| format!("write {}", output.display()))?;
            }
            println!("-> {}", display_path(output));
            Ok(0)
        }
        _ => unreachable!(),
    }
}

struct Spec {
    usage: &'static str,
    min: usize,
    max: usize,
    values: &'static [&'static str],
    flags: &'static [&'static str],
    required: Option<&'static str>,
    variadic: Option<&'static str>,
    repeatable: Option<&'static str>,
}

impl Spec {
    const fn new(
        usage: &'static str,
        min: usize,
        max: usize,
        values: &'static [&'static str],
        flags: &'static [&'static str],
    ) -> Self {
        Self { usage, min, max, values, flags, required: None, variadic: None, repeatable: None }
    }

    const fn requiring(mut self, option: &'static str) -> Self {
        self.required = Some(option);
        self
    }

    const fn variadic(mut self, option: &'static str) -> Self {
        self.variadic = Some(option);
        self
    }

    const fn repeatable(mut self, option: &'static str) -> Self {
        self.repeatable = Some(option);
        self
    }

    fn parse<'a>(&self, args: &[&'a str]) -> Result<Option<Args<'a>>> {
        let mut parsed = Args::default();
        let mut args = args.iter().copied().peekable();
        let mut positional = false;
        while let Some(arg) = args.next() {
            if !positional && arg == "--" {
                positional = true;
                continue;
            }
            if !positional && matches!(arg, "--help" | "-h") {
                return Ok(None);
            }
            if !positional && arg.starts_with('-') && arg != "-" {
                let (key, inline) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
                if self.variadic == Some(key) {
                    let values = if let Some(value) = inline {
                        vec![value]
                    } else {
                        let mut values = Vec::new();
                        while let Some(value) = args.next_if(|value| !value.starts_with('-') || *value == "-") {
                            values.push(value);
                        }
                        values
                    };
                    anyhow::ensure!(!values.is_empty(), "{key} requires one or more values");
                    parsed.multi = values;
                } else if self.values.contains(&key) || self.repeatable == Some(key) {
                    let value = inline
                        .or_else(|| args.next().filter(|value| !value.starts_with('-') || *value == "-" || value.parse::<i64>().is_ok()))
                        .with_context(|| format!("{key} requires a value"))?;
                    if self.repeatable == Some(key) {
                        parsed.multi.push(value);
                    } else {
                        parsed.values.insert(key, value);
                    }
                } else if inline.is_none() && self.flags.contains(&key) {
                    parsed.flags.insert(key);
                } else {
                    bail!("unknown option {arg}");
                }
            } else {
                parsed.pos.push(arg);
            }
        }
        if !(self.min..=self.max).contains(&parsed.pos.len()) {
            bail!("wrong number of positional arguments");
        }
        if let Some(required) = self.required {
            if !parsed.values.contains_key(required) {
                bail!("{required} is required");
            }
        }
        Ok(Some(parsed))
    }
}

#[derive(Default)]
struct Args<'a> {
    pos: Vec<&'a str>,
    values: BTreeMap<&'a str, &'a str>,
    multi: Vec<&'a str>,
    flags: HashSet<&'a str>,
}

impl<'a> Args<'a> {
    fn get(&self, option: &str) -> Option<&'a str> {
        self.values.get(option).copied()
    }
}

fn read(path: &Path) -> Result<String> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn create(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    File::create_new(path)
        .and_then(|mut file| file.write_all(contents.as_ref()))
        .with_context(|| format!("create {}", path.display()))
}

/// Resolve existing components, preserving the path of a destination that has
/// not been created yet.
fn resolve(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut result = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => { result.pop(); }
            Component::CurDir => {}
            part => {
                result.push(part);
                match result.canonicalize() {
                    Ok(path) => result = path,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error).with_context(|| format!("resolve {}", result.display())),
                }
            }
        }
    }
    // Keep native paths usable on Windows while avoiding the extended prefix
    // in displayed paths when the standard library accepts a normal path.
    #[cfg(windows)]
    if let Some(path) = result.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        if let Some(share) = path.strip_prefix(r"UNC\") {
            return Ok(PathBuf::from(format!(r"\\{share}")));
        }
        return Ok(PathBuf::from(path));
    }
    Ok(result)
}

fn display_path(path: &Path) -> String {
    let path: PathBuf = path.components().collect();
    if path.as_os_str().is_empty() { ".".into() } else { path.display().to_string() }
}

fn portable_path(path: &Path) -> String {
    let path = display_path(path);
    if cfg!(windows) { path.replace('\\', "/") } else { path }
}

fn normalize_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}

/// Walk the ordered dependency edges, returning targets when first seen.
fn reachable<'a>(
    seeds: impl IntoIterator<Item = &'a str>,
    mut neighbors: impl FnMut(&str) -> Vec<&'a str>,
    include_seeds: bool,
) -> Vec<&'a str> {
    let mut todo: Vec<_> = seeds.into_iter().collect();
    let mut reached = if include_seeds { todo.clone() } else { Vec::new() };
    let mut seen: HashSet<_> = reached.iter().copied().collect();
    while let Some(node) = todo.pop() {
        for target in neighbors(node) {
            if seen.insert(target) {
                reached.push(target);
                todo.push(target);
            }
        }
    }
    reached
}

fn files(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let root = glob::Pattern::escape(root.to_str().context("harness path must be UTF-8")?);
    let mut paths = glob::glob(&format!("{root}/{pattern}"))?
        .filter_map(Result::ok)
        .collect::<Vec<_>>();
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literature(root: &Path, args: &[&str]) -> Result<i32> {
        let mut command = vec!["literature".into(), "--root".into(), root.as_os_str().into()];
        command.extend(args.iter().copied().map(OsString::from));
        run(&command)
    }

    #[test]
    fn inhibitor_commands_keep_their_explicit_root_and_confirmation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join("harness.toml"), "").unwrap();
        let find = [
            "inhibitor-find",
            "--drug",
            "Example Compound",
            "--target",
            "Example Target",
            "--background",
            "PMID:123",
            "--citation",
            "DOI:10.0000/example",
        ];
        let unrooted = std::iter::once("literature")
            .chain(find)
            .map(OsString::from)
            .collect::<Vec<_>>();
        assert!(run(&unrooted)
            .unwrap_err()
            .to_string()
            .contains("explicit --root"));
        assert_eq!(literature(&root, &find).unwrap(), 0);
        assert_eq!(
            literature(&root, &["inhibitor", "init", "example"]).unwrap(),
            0
        );
        assert!(root.join("inhibitors/example.json").is_file());
        assert_eq!(
            literature(&root, &["inhibitor", "plan", "example"]).unwrap(),
            0
        );
        let error = literature(
            &root,
            &["inhibitor", "save", "example", "--confirm", &"0".repeat(64)],
        )
        .unwrap_err();
        assert!(error.to_string().contains("stale confirmation"));
        assert!(!root.join("collections").exists());
    }

    #[test]
    fn ordinary_literature_workflow_plans_from_a_local_index() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("literature");
        fs::create_dir_all(root.join("pool/claims")).unwrap();
        fs::write(root.join("harness.toml"), "").unwrap();
        fs::write(
            root.join("pool/claims/arc.md"),
            "---\nid: arc\ntitle: Arc length\n---\n",
        )
        .unwrap();
        assert_eq!(literature(&root, &["export"]).unwrap(), 0);
        assert_eq!(
            literature(&root, &["workflow", "init", "weekly"]).unwrap(),
            0
        );
        assert_eq!(
            literature(&root, &["workflow", "plan", "weekly"]).unwrap(),
            0
        );
        assert!(!root.join("collections").exists());
        assert!(!root.join("inhibitors").exists());
    }
}
