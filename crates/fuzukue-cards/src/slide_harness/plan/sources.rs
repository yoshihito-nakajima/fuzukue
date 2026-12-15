use super::*;
use crate::{card_sections, legacy_harness_yaml, literature::Harness, split_frontmatter};
use serde_yaml::Value as Yaml;
use std::path::PathBuf;

pub(super) fn digest(path: &Path) -> Result<String> {
    ensure!(path.is_file(), "expected a regular file");
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

type Cards = BTreeMap<String, (PathBuf, Yaml)>;
pub(super) enum Index {
    Cards(Cards),
    Literature(Box<Harness>, Yaml),
}

fn load(workspace: &Path, root: &Path, kind: &str) -> Result<Index> {
    let manifest = workspace_paths::resolve(workspace, root, Path::new("harness.toml"))?;
    ensure!(manifest.is_file(), "missing harness.toml");
    if kind == "literature" {
        let harness = Harness::load(root)?;
        let path = workspace_paths::resolve(workspace, root, Path::new("pool/anchors.yaml"))?;
        let anchors = if path.try_exists()? {
            ensure!(path.is_file(), "invalid literature anchors");
            legacy_harness_yaml(&fs::read_to_string(path)?)?
        } else {
            Yaml::Null
        };
        return Ok(Index::Literature(Box::new(harness), anchors));
    }
    let mut cards = Cards::new();
    let config: toml::Table = toml::from_str(&fs::read_to_string(manifest)?)?;
    let folders = match kind {
        "writing" => vec![(
            config
                .get("cards_dir")
                .and_then(toml::Value::as_str)
                .unwrap_or("cards"),
            2,
            2,
        )],
        "method" => vec![("src", 1, 1), ("pool", 1, usize::MAX), ("route", 3, 3)],
        _ => bail!("unsupported {kind} source; leaving anchors unchanged"),
    };
    for (name, min, max) in folders {
        let base = workspace_paths::resolve(workspace, root, Path::new(name))?;
        if !base.try_exists()? {
            continue;
        }
        for entry in walkdir::WalkDir::new(base).max_depth(max) {
            let entry = entry?;
            let path = entry.path();
            ensure!(!entry.file_type().is_symlink(), "linked card input");
            if entry.depth() < min || path.extension().is_none_or(|ext| ext != "md") {
                continue;
            }
            if kind == "method"
                && name == "route"
                && !matches!(
                    path.parent()
                        .and_then(Path::file_name)
                        .and_then(|s| s.to_str()),
                    Some("card" | "map" | "finding")
                )
            {
                continue;
            }
            ensure!(entry.file_type().is_file(), "expected a card file");
            let text = fs::read_to_string(path)?;
            let (front, _) = split_frontmatter(&text).context("missing card metadata")?;
            let data = legacy_harness_yaml(front)?;
            let id = data["id"].as_str().context("missing card id")?.to_owned();
            ensure!(
                kind != "writing" || path.file_stem().is_some_and(|file| file == id.as_str()),
                "Writing filename differs from ID"
            );
            ensure!(
                cards.insert(id, (path.to_owned(), data)).is_none(),
                "ambiguous evidence ID"
            );
        }
    }
    Ok(Index::Cards(cards))
}

pub(super) fn version(
    workspace: &Path,
    dir: &Path,
    source: &Source,
    id: &str,
    cache: &mut BTreeMap<(String, PathBuf), Index>,
) -> Result<Value> {
    let root = workspace_paths::resolve(workspace, dir, Path::new(&source.path))?;
    if source.kind == "file" {
        return Ok(json!(["file", source.path, digest(&root)?]));
    }
    let index = match cache.entry((source.kind.clone(), root.clone())) {
        std::collections::btree_map::Entry::Vacant(e) => {
            e.insert(load(workspace, &root, &source.kind)?)
        }
        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
    };
    match index {
        Index::Literature(h, anchors) => {
            let mut versions = BTreeMap::new();
            let mut queue = vec![id];
            while let Some(name) = queue.pop() {
                if versions.contains_key(name) {
                    continue;
                }
                let fp = h
                    .fingerprints
                    .get(name)
                    .with_context(|| format!("unknown literature dependency {name}"))?;
                versions.insert(name, fp);
                let fields = if let Some(claim) = h.claims.get(name) {
                    &claim.metadata.fields
                } else if let Some(record) = h.records.get(name) {
                    &record.fields
                } else {
                    continue;
                };
                for key in ["supports", "against", "null", "context", "searches", "ext"] {
                    if let Some(values) = fields.get(key) {
                        for dep in values
                            .as_sequence()
                            .context("invalid literature dependencies")?
                        {
                            let dep = dep.as_str().context("invalid literature reference")?;
                            if let Some(saved) = anchors[name].get(dep) {
                                ensure!(
                                    saved.as_str().is_some()
                                        && saved.as_str()
                                            == h.fingerprints.get(dep).map(String::as_str),
                                    "stale literature source {name}/{dep}"
                                );
                            } else {
                                eprintln!("SOURCE-NO-ANCHOR {name}/{dep}");
                            }
                            queue.push(dep);
                        }
                    }
                }
            }
            Ok(json!(["literature", source.path, versions]))
        }
        Index::Cards(cards) => {
            let (path, meta) = cards
                .get(id)
                .with_context(|| format!("missing card {id}"))?;
            let sha = digest(path)?;
            if source.kind == "writing" {
                return Ok(json!(["writing", source.path, sha]));
            }
            let kind = meta["kind"].as_str().context("missing Method kind")?;
            ensure!(
                kind != "run" && meta["book_basis"].is_null(),
                "Method run or pinned Book needs its native fingerprint"
            );
            let raw = fs::read_to_string(path)?;
            let (_, body) = split_frontmatter(&raw).context("missing card metadata")?;
            let body = card_sections(body)
                .filter(|(k, _)| *k != "注意")
                .map(|(k, v)| {
                    format!(
                        "{k}\0{}",
                        v.split_whitespace().collect::<Vec<_>>().join(" ")
                    )
                })
                .collect::<Vec<_>>()
                .join("\0");
            let mut extra = String::new();
            if kind == "step" {
                let code = &meta["code"];
                let src = cards
                    .get(code["src"].as_str().context("missing code source")?)
                    .context("unknown code source")?;
                let base = workspace_paths::resolve(
                    workspace,
                    &root,
                    Path::new(src.1["code_root"].as_str().context("missing code root")?),
                )?;
                let file = workspace_paths::resolve(
                    workspace,
                    &base,
                    Path::new(code["file"].as_str().context("missing code file")?),
                )?;
                ensure!(file.is_file(), "missing implementation");
                let lines = fs::read_to_string(file)?
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                let range = code["lines"]
                    .as_sequence()
                    .filter(|l| l.len() == 2)
                    .context("missing code range")?;
                let first = range[0]
                    .as_u64()
                    .filter(|a| *a > 0)
                    .context("bad code range")? as usize;
                let last = range[1].as_u64().context("bad code range")? as usize;
                let rows = lines.split('\n').collect::<Vec<_>>();
                ensure!(first <= last && last <= rows.len(), "invalid code lines");
                let text = rows[first - 1..last]
                    .iter()
                    .map(|s| s.trim_end())
                    .collect::<Vec<_>>()
                    .join("\n");
                extra = format!("{:x}", Sha256::digest(text))[..8].to_string();
            }
            let variant = meta["variant"].as_str().unwrap_or("");
            let fp = format!(
                "{:x}",
                Sha256::digest(format!("{kind}\0{variant}\0{body}\0{extra}"))
            );
            Ok(json!(["method", source.path, sha, &fp[..8]]))
        }
    }
}
