//! Selection and review planning. Publication revalidates the selection.
mod rounds;
use super::{hash, json_tokens, reader, sequence, Args, Json, ID};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

pub(super) fn command(command: &str, path: &Path, args: &Args<'_>) -> Result<i32> {
    let root = path.canonicalize()?;
    let data = if command == "rounds" {
        rounds::command(&root, args)?
    } else {
        let project = reader::load_local(&root)?;
        return reader::textbook::publication::command(&project, args);
    };
    serde_json::to_writer(std::io::stdout().lock(), &data)?;
    println!();
    Ok(0)
}

// Include missing leaf files in path validation. Existing symlinks, including
// dangling ones, must not become implicit references to unrelated projects.
fn local(root: &Path, name: &str) -> Result<PathBuf> {
    let path = Path::new(name);
    let rel = if path.is_absolute() {
        path.strip_prefix(root).context("path outside workspace")?
    } else {
        path
    };
    let mut base = root.to_owned();
    for part in rel.components() {
        match part {
            Component::Normal(part) => base.push(part),
            Component::CurDir => continue,
            _ => anyhow::bail!("unsafe relative path"),
        }
        if let Ok(meta) = base.symlink_metadata() {
            ensure!(
                meta.is_file() || meta.is_dir(),
                "symlink or special file in Method input"
            );
        }
    }
    Ok(base)
}

fn digest(path: &Path) -> Result<String> {
    ensure!(
        path.is_file() && path.metadata()?.len() > 0,
        "empty or missing Method input"
    );
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

fn record(path: &Path) -> Result<(Json, String)> {
    ensure!(
        path.is_file() && path.metadata()?.len() <= 16 * 1024 * 1024,
        "missing or oversized Method record"
    );
    let data = fs::read(path)?;
    Ok((serde_json::from_slice(&data)?, hash(data)))
}

fn validate_plan<'a>(plan: &'a Json, sha: &str, pages: u64) -> Result<&'a Vec<Json>> {
    ensure!(plan["sha256"] == sha, "plan belongs to a different PDF");
    let units = plan["units"].as_array().context("missing units")?;
    let (mut first, mut end, mut ids) = (0, 0u64, BTreeSet::new());
    for unit in units {
        let id = unit["id"].as_str().context("missing unit id")?;
        let a = unit["first"].as_u64().context("missing first page")?;
        let b = unit["last"].as_u64().context("missing last page")?;
        ensure!(
            ID.is_match(id)
                && id != "paper"
                && ids.insert(id)
                && a >= first
                && a <= end.saturating_add(1)
                && a >= 1
                && a <= b
                && b >= end
                && b <= pages
                && unit["goal"].as_str().is_some_and(|g| !g.trim().is_empty()),
            "invalid unit, order, range or goal: {id}"
        );
        (first, end) = (a, b);
    }
    ensure!(end == pages, "missing final pages");
    Ok(units)
}

fn validate_receipt<'a>(rec: &'a Json, id: &str, stage: &str, author: &str) -> Result<&'a str> {
    let files = rec["files"]
        .as_object()
        .context("missing receipt file hashes")?;
    let report = rec["report"].as_str().context("missing review report")?;
    ensure!(
        files.contains_key(report),
        "report is not part of the receipt"
    );
    if stage == "write" {
        ensure!(files.len() >= 2, "writing requires the text and report");
    }
    if stage == "assemble" {
        let mut names = BTreeSet::from([report]);
        for key in ["faithful", "reader", "appendices", "lecture", "checks"] {
            let name = rec[key].as_str().context("missing assembly output")?;
            ensure!(
                files.contains_key(name) && names.insert(name),
                "missing or duplicate assembly output"
            );
        }
    }
    let worker = rec["worker"].as_str().context("missing worker")?;
    ensure!(
        rec["unit"] == id
            && rec["result"] == "pass"
            && rec["stage"] == stage
            // The recorded model is provenance. A fixed role can use a
            // different family and old approvals survive version changes.
            && rec["model"].as_str().is_some_and(|s| !s.is_empty() && s.len()<=256
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b)))
            && rec.get("role").is_none_or(|r| r==stage)
            && rec.get("assistance_only").is_none_or(|v| v==false)
            && !worker.trim().is_empty()
            && worker != author,
        "invalid or non-independent receipt: {id}/{stage}"
    );
    Ok(worker)
}

fn pending(workspace: &Path, name: &str) -> Result<Json> {
    let job = local(workspace, name)?;
    ensure!(job.is_dir(), "missing job");
    let (source, _) = record(&local(&job, "source.json")?)?;
    let pdf = local(
        workspace,
        source["pdf"].as_str().context("missing PDF path")?,
    )?;
    let sha = digest(&pdf)?;
    ensure!(source["sha256"] == sha, "Method source PDF changed");
    let pages = source["pages"]
        .as_u64()
        .filter(|n| *n > 0)
        .context("invalid page count")?;
    let plan_path = local(&job, "plan.json")?;
    if !plan_path.try_exists()? {
        return Ok(
            json!({"stage":"plan","unit":{"id":"paper","first":1,"last":pages},"basis":sha}),
        );
    }
    let (plan, plan_sha) = record(&plan_path)?;
    let units = validate_plan(&plan, &sha, pages)?;
    let whole = json!({"id":"paper","first":1,"last":pages,"goal":"原著全体と実装のつながり"});
    let mut reviewed = Vec::<String>::new();
    for unit in units.iter().chain([&whole]) {
        let id = unit["id"].as_str().unwrap();
        let (scope, stages) = if id == "paper" {
            (json!([plan_sha, reviewed]), ["assemble", "inspect"])
        } else {
            (json!([sha, unit]), ["write", "review"])
        };
        let mut basis = hash(json_tokens(&scope, true));
        let mut author = String::new();
        for stage in stages {
            let next = || json!({"stage":stage,"unit":unit,"basis":basis});
            let path = local(&job, &format!("accepted/{id}/{stage}.json"))?;
            if !path.try_exists()? {
                return Ok(next());
            }
            let (rec, rev) = record(&path)?;
            if rec["basis"] != basis {
                return Ok(next());
            }
            let files = rec["files"]
                .as_object()
                .filter(|f| !f.is_empty())
                .context("missing receipt files")?;
            for (file, expected) in files {
                let path = local(workspace, file)?;
                if !path.is_file() || path.metadata()?.len() == 0 || expected != &digest(&path)? {
                    return Ok(next());
                }
            }
            let worker = validate_receipt(&rec, id, stage, &author)?;
            author = worker.to_owned();
            basis = rev;
        }
        reviewed.push(basis);
    }
    Ok(json!({"stage":"checked","basis":reviewed.last(),"pages":pages}))
}

// A selection is a reading plan over the native route, not a publication receipt
// for a fully typeset lecture. Keep candidates, selected cards and omissions apart.
pub(super) fn selection(
    root: &super::Root, route: &str, query: &str, mode: &str, limit: Option<usize>, suggest: bool,
) -> Result<Json> {
    let path = &root.path;
    ensure!(ID.is_match(route), "invalid route");
    let query = query.trim();
    let query = query
        .strip_prefix("[[")
        .and_then(|q| q.strip_suffix("]]"))
        .unwrap_or(query)
        .trim();
    ensure!(!query.is_empty() && query.len() <= 4096, "empty or oversized target");
    ensure!(
        matches!(mode, "standard" | "summary" | "detailed" | "implementation"),
        "invalid mode"
    );
    ensure!(limit != Some(0), "expected a positive --max-cards");
    ensure!(root.errors.is_empty(), "invalid or ambiguous Method cards");
    let routes = reader::ordered_routes(root, route)?;
    let mut candidates = Vec::new();
    let mut order = Vec::<&str>::new();
    let mut revisions = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let equation = regex::Regex::new(r"\\label\{(eq:[a-z][a-z0-9-]*)\}")?;
    let line = regex::Regex::new(r"^(.+):([0-9]+)(?:-([0-9]+))?$")?;
    let mut position = 0;
    for (name, data) in routes {
        let rel = format!("route/{name}/route.yaml");
        revisions.insert(rel.clone(), digest(&local(path, &rel)?)?);
        let relative = format!("route/{name}/prerequisites.yaml");
        let prerequisites = local(path, &relative)?;
        if prerequisites.try_exists()? {
            ensure!(prerequisites.is_file() && prerequisites.metadata()?.len() <= 1024 * 1024, "invalid or oversized prerequisites");
            revisions.insert(relative, digest(&prerequisites)?);
        }
        for section in sequence(&data["sections"]) {
            position += 1;
            let mut ids = Vec::new();
            for item in sequence(&section["items"]) {
                let id = item
                    .as_str()
                    .or_else(|| item["card"].as_str())
                    .filter(|id| ID.is_match(id))
                    .context("invalid route item")?;
                let card = root
                    .card(id)
                    .with_context(|| format!("missing Method card {id}"))?;
                ids.push(id);
                if !seen.insert(id) {
                    continue;
                }
                order.push(id);
                let title = card.text("title", id);
                candidates.push(json!({"kind":"card","focus":id,"ids":[id],"label":title}));
                let mut labels = BTreeSet::new();
                for (heading, text) in &card.sections {
                    if matches!(heading.as_str(), "証明" | "Proof") {
                        candidates.push(json!({"kind":"proof","focus":format!("proof:{id}"),"ids":[id],"label":format!("{title}の証明")}));
                    }
                    for m in equation.captures_iter(text) {
                        ensure!(labels.insert(m[1].to_owned()), "duplicate equation in {id}");
                    }
                }
                for key in card.refs("equations").into_iter().chain(card.refs("book_displays")) {
                    ensure!(ID.is_match(key), "invalid equation name in {id}");
                    labels.insert(format!("eq:{key}"));
                }
                for key in labels {
                    candidates.push(json!({"kind":"equation","focus":key,"ids":[id],"label":key}));
                }
                let code = card.get("code");
                if let (Some(file), Some(q)) = (code["file"].as_str(), line.captures(query)) {
                    let start = q[2].parse::<u64>()?;
                    let end = q
                        .get(3)
                        .map(|n| n.as_str().parse::<u64>())
                        .transpose()?
                        .unwrap_or(start);
                    if file == &q[1]
                        && start > 0
                        && start <= end
                        && code["lines"][0].as_u64().is_some_and(|x| x <= start)
                        && code["lines"][1].as_u64().is_some_and(|x| x >= end)
                    {
                        candidates.push(json!({"kind":"code","focus":query,"ids":[id],"label":title,"file":file,"lines":[start,end]}));
                    }
                }
            }
            let title = section["title"].as_str().unwrap_or("");
            candidates.push(json!({"kind":"section","focus":section["id"].as_str().map(|s|format!("sec:{s}")).unwrap_or_else(||format!("§{position}")),"label":title,"ids":ids}));
        }
    }
    let relative = format!("route/{route}/excerpts.yaml");
    let topics = local(path, &relative)?;
    if topics.try_exists()? {
        ensure!(topics.is_file() && topics.metadata()?.len() <= 4 * 1024 * 1024, "invalid or oversized excerpt topics");
        let data = super::legacy_harness_yaml(&fs::read_to_string(&topics)?)?;
        revisions.insert(relative, digest(&topics)?);
        if let Some(topics) = data.get("topics") {
            for (topic, values) in topics.as_mapping().context("invalid topics")? {
                let label = topic
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .context("invalid topic name")?;
                let values = values.as_sequence().context("invalid topic cards")?;
                ensure!(
                    !values.is_empty()
                        && values
                            .iter()
                            .all(|id| id.as_str().is_some_and(|id| seen.contains(id))),
                    "topic outside route"
                );
                let ids = order
                    .iter()
                    .filter(|id| values.iter().any(|item| item.as_str() == Some(**id)))
                    .collect::<Vec<_>>();
                candidates.push(json!({"kind":"topic","focus":label,"label":label,"ids":ids}));
            }
        }
    }
    if suggest {
        let term = query.to_lowercase();
        return Ok(Json::Array(
            candidates
                .into_iter()
                .filter(|t| {
                    ["focus", "label"]
                        .iter()
                        .any(|k| t[*k].as_str().unwrap_or("").to_lowercase().contains(&term))
                })
                .take(8)
                .collect(),
        ));
    }
    let mut selected: Vec<_> = candidates.iter().filter(|t| t["focus"] == query).collect();
    if selected.is_empty() {
        selected = candidates.iter().filter(|t| t["label"] == query).collect();
    }
    ensure!(
        selected.len() == 1,
        "missing or ambiguous excerpt target; inspect --suggest"
    );
    let target = selected[0];
    let seeds = target["ids"]
        .as_array()
        .context("invalid target")?
        .iter()
        .filter_map(Json::as_str)
        .collect::<BTreeSet<_>>();
    ensure!(!seeds.is_empty(), "empty excerpt target");
    let mut why = BTreeMap::<&str, Vec<String>>::new();
    for id in &seeds {
        why.insert(id, vec!["target".into()]);
    }
    let mut steps = Vec::new();
    for id in &order {
        let card = root.card(id).unwrap();
        if card.kind() == "step"
            && (seeds.contains(id) || card.refs("realizes").iter().any(|v| seeds.contains(v)))
        {
            steps.push(*id);
            if mode != "summary" {
                why.entry(id).or_default().push("direct calculation".into());
            }
        }
    }
    ensure!(
        mode != "implementation" || !steps.is_empty(),
        "no direct implementation for target"
    );
    let mut queue = why.keys().copied().collect::<Vec<_>>();
    while let Some(id) = queue.pop() {
        let card = root.card(id).unwrap();
        let mut dependencies = card.refs("requires");
        if card.kind() == "step" {
            dependencies.extend(card.refs("realizes"));
        }
        if mode == "detailed" {
            dependencies.extend(card.refs("references"));
            dependencies.extend(super::check::mentions(card));
        }
        for dep in dependencies {
            ensure!(seen.contains(dep), "prerequisite outside route: {dep}");
            if !why.contains_key(dep) {
                queue.push(dep);
            }
            let reasons = why.entry(dep).or_default();
            if !reasons.iter().any(|s| s == id) {
                reasons.push(id.to_owned());
            }
        }
    }
    let (cards, omitted): (Vec<_>, Vec<_>) = order.into_iter().partition(|id| why.contains_key(id));
    let mut calculations = Vec::new();
    let mut proofs = Vec::new();
    let mut locations = BTreeMap::new();
    for id in &cards {
        let card = root.card(id).unwrap();
        revisions.insert(
            card.path.strip_prefix(path)?.to_string_lossy().into_owned(),
            digest(&card.path)?,
        );
        if card
            .sections
            .iter()
            .any(|(heading, _)| matches!(heading.as_str(), "証明" | "Proof"))
        {
            proofs.push(*id);
        }
        if !card.get("sources").is_null() {
            locations.insert(id, card.get("sources"));
        }
        if card.kind() == "step" {
            let code = card.get("code");
            let src = code["src"]
                .as_str()
                .and_then(|id| root.card(id))
                .context("missing implementation source")?;
            let dir = local(
                path,
                src.get("code_root").as_str().context("missing code root")?,
            )?;
            let file = local(
                &dir,
                code["file"]
                    .as_str()
                    .context("missing implementation file")?,
            )?;
            ensure!(file.is_file() && file.metadata()?.len() <= 16 * 1024 * 1024, "missing or oversized code file");
            let lines = super::check::code_lines(root, card)?.map_err(anyhow::Error::msg)?;
            ensure!(lines.path == file, "inconsistent implementation path");
            revisions.insert(
                src.path.strip_prefix(path)?.to_string_lossy().into_owned(),
                digest(&src.path)?,
            );
            calculations.push(json!({"card":id,"file":code["file"],"lines":[lines.first,lines.last],"sha256":hash(lines.lines.join("\n"))}));
        }
    }
    let mut plan = json!({"schema":"method-route-selection-v1","route":route,"mode":mode,"target":target,"cards":cards,"why":why,"omitted":omitted,
        "proofs":proofs,"calculations":calculations,"source_locations":locations,"revisions":revisions,"over_limit":limit.is_some_and(|n|cards.len()>n)});
    plan["plan_id"] = Json::String(hash(json_tokens(&plan, true)));
    Ok(plan)
}
