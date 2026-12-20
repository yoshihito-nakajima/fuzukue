use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;
use std::io::{self, Read};
use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use fuzukue_reading::html::escape;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{
    expect_revision, hash, layout, reader, revision, role, scoped, text, write, EDIT_LIMIT, ID,
    ROLES,
};
use crate::research_harness::native::method::{check, parse_card_source, sequence, Card, Root};
use crate::research_harness::native::portable_path;

type Fields = BTreeMap<String, String>;
type SourceFiles = BTreeMap<PathBuf, Result<SourceText, String>>;

struct SourceText {
    content: String,
    line_ends: Vec<usize>,
}

impl SourceText {
    fn cache<'a>(files: &'a mut SourceFiles, path: PathBuf) -> Result<&'a Self> {
        files
            .entry(path.clone())
            .or_insert_with(|| {
                text(&path, EDIT_LIMIT)
                    .map(|content| {
                        let mut line_ends = content
                            .match_indices('\n')
                            .map(|(index, _)| index + 1)
                            .collect::<Vec<_>>();
                        if line_ends.last().copied().unwrap_or(0) < content.len() {
                            line_ends.push(content.len());
                        }
                        Self { content, line_ends }
                    })
                    .map_err(|error| format!("{error:#}"))
            })
            .as_ref()
            .map_err(|message| anyhow::anyhow!("{message}"))
    }

    fn excerpt(&self, range: &Range) -> Result<&str> {
        let [first, last] = range.lines;
        let count = self.line_ends.len();
        ensure!(first >= 1 && last >= first && last <= count,
            "Range {first}–{last} is outside {count} lines in {}. Repair the locator or restore the source.", range.file);
        let start = first
            .checked_sub(2)
            .map_or(0, |index| self.line_ends[index]);
        Ok(&self.content[start..self.line_ends[last - 1]])
    }
}

#[derive(Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Observation {
    fields: Fields,
    dependencies: Fields,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviews {
    version: u32,
    nodes: BTreeMap<String, Observation>,
}

#[derive(Serialize)]
struct Diagnostic {
    code: &'static str,
    node: String,
    message: String,
}

#[derive(Default, Serialize)]
pub(super) struct Node {
    pub path: Option<String>,
    kind: String,
    role: Option<String>,
    title: String,
    origin: Option<String>,
    range: Option<Range>,
    run_state: Option<&'static str>,
    state: &'static str,
    freshness: &'static str,
    action: Option<&'static str>,
    reasons: Vec<String>,
    #[serde(skip)]
    fields: Fields,
    #[serde(skip)]
    broken: bool,
}

impl Node {
    fn next(&mut self, state: &'static str, action: &'static str) {
        self.state = state;
        self.action = Some(action);
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Range {
    id: String,
    src: String,
    file: String,
    lines: [usize; 2],
    language: String,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    excerpt: Option<String>,
}

#[derive(Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Edge {
    from: String,
    to: String,
    field: String,
    dependency: bool,
}

pub(in crate::research_harness::native::method) struct Graph {
    nodes: BTreeMap<String, Node>,
    edges: BTreeSet<Edge>,
    diagnostics: Vec<Diagnostic>,
    route_diagnostics: Vec<check::Issue>,
    dependencies: BTreeMap<String, BTreeSet<String>>,
    dependents: BTreeMap<String, BTreeSet<String>>,
    order: Vec<String>,
    observations: BTreeMap<String, Observation>,
    review_path: PathBuf,
    reviews: Reviews,
    pub revision: String,
}

impl Graph {
    pub fn load(root: &Root, route: &str) -> Result<Self> {
        let review_path = scoped(&root.path, &format!("route/{route}/reviews.json"))?;
        let saved = review_path
            .try_exists()?
            .then(|| text(&review_path, EDIT_LIMIT))
            .transpose()?;
        let reviews = saved
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .context("METHOD-REVIEW: invalid review ledger; restore or repair it")?
            .unwrap_or(Reviews {
                version: 1,
                nodes: BTreeMap::new(),
            });
        ensure!(
            reviews.version == 1,
            "METHOD-REVIEW: unsupported review ledger version"
        );
        let mut graph = Self {
            nodes: BTreeMap::new(),
            edges: BTreeSet::new(),
            diagnostics: Vec::new(),
            route_diagnostics: Vec::new(),
            dependencies: BTreeMap::new(),
            dependents: BTreeMap::new(),
            order: Vec::new(),
            observations: BTreeMap::new(),
            review_path,
            reviews,
            revision: String::new(),
        };
        let mut queue = BTreeSet::new();
        let mut sources = SourceFiles::new();
        for (name, data) in reader::ordered_routes(root, route)? {
            check::check_route(root, name, &mut graph.route_diagnostics);
            for item in sequence(&data["sections"]).flat_map(|section| sequence(&section["items"]))
            {
                let id = reader::route_only::item_id(item)?;
                queue.insert(id.to_owned());
            }
            queue.extend(reader::route_only::ledgers(root, name).map(|(id, _)| id.to_owned()));
        }
        while let Some(id) = queue.pop_first() {
            let key = card_key(&id);
            if graph.nodes.contains_key(&key) {
                continue;
            }
            let Some(card) = root.card(&id) else {
                graph.nodes.insert(
                    key.clone(),
                    Node {
                        kind: "missing".into(),
                        title: id,
                        ..Node::default()
                    },
                );
                graph.problem(
                    &key,
                    "MISSING-CARD",
                    "Restore the card or repair the route item or reference.",
                );
                continue;
            };
            graph.add_card(root, &id, card, &mut queue, &mut sources)?;
        }
        for edge in graph.edges.iter().filter(|edge| edge.dependency) {
            graph
                .dependencies
                .entry(edge.from.clone())
                .or_default()
                .insert(edge.to.clone());
            graph
                .dependents
                .entry(edge.to.clone())
                .or_default()
                .insert(edge.from.clone());
        }
        graph.evaluate()?;
        graph.revision = revision(&(saved, &graph.observations, &graph.diagnostics))?;
        Ok(graph)
    }

    fn add_card(
        &mut self,
        root: &Root,
        id: &str,
        card: &Card,
        queue: &mut BTreeSet<String>,
        sources: &mut SourceFiles,
    ) -> Result<()> {
        let key = &card_key(id);
        let relative = portable_path(card.path.strip_prefix(&root.path)?);
        let raw = text(&scoped(&root.path, &relative)?, EDIT_LIMIT)?;
        let (mut meta, body) = parse_card_source(&raw)?;
        // Range readings are recorded on the individual range nodes.
        meta.remove("ranges");
        let mut node = Node {
            path: Some(relative.clone()),
            kind: card.kind().into(),
            role: role(card).map(str::to_owned),
            title: card.text("title", id),
            origin: card.get("origin").as_str().map(str::to_owned),
            fields: BTreeMap::from([
                ("path".into(), revision(&relative)?),
                ("body".into(), hash(body)),
                ("metadata".into(), revision(&meta)?),
            ]),
            ..Node::default()
        };
        let mut problems = Vec::new();
        if card.get("method_role").is_null() {
            if !super::super::LOCALE.kinds.contains_key(card.kind()) {
                problems.push(("CARD-KIND", "Choose a supported Method card kind.".into()));
            }
        } else {
            if !ROLES
                .iter()
                .any(|&(role, kind)| node.role.as_deref() == Some(role) && node.kind == kind)
            {
                problems.push(("CARD-ROLE", "method_role must match the card kind.".into()));
            }
            for field in ["requires", "evidence", "produced_by", "answered_by"] {
                if let Some(value) = card.meta.get(field) {
                    if !value.as_sequence().is_some_and(|values| {
                        values
                            .iter()
                            .all(|value| value.as_str().is_some_and(|id| ID.is_match(id)))
                    }) {
                        problems
                            .push(("CARD-LINK", format!("{field} must be a list of card IDs.")));
                    }
                }
            }
            if role(card) == Some("purpose") && card.refs("answered_by").is_empty() {
                problems.push(("OPEN-PURPOSE", "Add a claim card to answered_by.".into()));
            }
        }
        if card.kind() == "run" {
            let state = if card.get("command").is_null() {
                "unconfigured"
            } else {
                match run_observation(root, id, card) {
                    Ok((state, fields)) => {
                        node.fields.extend(fields);
                        state
                    }
                    Err(error) => {
                        problems.push(("RUN-INPUT", format!("{error:#}")));
                        "invalid"
                    }
                }
            };
            node.run_state = Some(state);
            node.fields.insert("run_state".into(), state.into());
        }
        if card.kind() == "figure" {
            if let Some(image) = card.get("image").as_str() {
                match scoped(&root.path, image).and_then(|path| {
                    ensure!(path.is_file(), "expected a regular figure file");
                    let mut file = std::fs::File::open(path)?.take(EDIT_LIMIT + 1);
                    let mut digest = Sha256::new();
                    let size = io::copy(&mut file, &mut digest)?;
                    ensure!(size <= EDIT_LIMIT, "figure exceeds source size limit");
                    Ok(format!("{:x}", digest.finalize()))
                }) {
                    Ok(digest) => {
                        node.fields.insert("figure".into(), digest);
                    }
                    Err(error) => problems.push(("FIGURE-INPUT", format!("{error:#}"))),
                }
            }
        }
        self.nodes.insert(key.into(), node);
        for (code, message) in problems {
            self.problem(key, code, message);
        }
        for (field, target) in reader::route_only::references(card) {
            if check::external(field, target).is_some() {
                continue;
            }
            queue.insert(target.to_owned());
            let dependency = matches!(
                field,
                "requires" | "evidence" | "produced_by" | "sources" | "lineage"
            ) || (field == "answered_by" && role(card) == Some("purpose"))
                || (field == "src" && card.kind() == "run");
            self.edge(key, &card_key(target), field, dependency);
            if root.card(target).is_none() {
                self.problem(
                    key,
                    "BROKEN-LINK",
                    format!("Repair {field}: card {target} could not be found."),
                );
            }
        }
        self.ranges(root, key, id, card, queue, sources)
    }

    fn ranges(
        &mut self,
        root: &Root,
        key: &str,
        id: &str,
        card: &Card,
        queue: &mut BTreeSet<String>,
        sources: &mut SourceFiles,
    ) -> Result<()> {
        let mut ranges = Vec::new();
        if let Some(config) = card.meta.get("ranges") {
            if let Some(rows) = config.as_sequence().filter(|_| card.kind() == "step") {
                for (index, row) in rows.iter().enumerate() {
                    match serde_yaml::from_value::<Range>(row.clone()) {
                        Ok(range) => ranges.push(range),
                        Err(error) => self.problem(
                            key,
                            "BAD-RANGE",
                            format!("ranges entry {}: {error}", index + 1),
                        ),
                    }
                }
            } else {
                self.problem(
                    key,
                    "BAD-RANGE",
                    "Only step cards can declare a ranges list.",
                );
            }
        }
        let code = card.get("code");
        if card.kind() == "step" && !code.is_null() {
            match (
                code["src"].as_str(),
                code["file"].as_str(),
                serde_yaml::from_value(code["lines"].clone()),
            ) {
                (Some(src), Some(file), Ok(lines)) => ranges.push(Range {
                    id: "legacy-code".into(),
                    src: src.into(),
                    file: file.into(),
                    lines,
                    language: card.get("lang").as_str().unwrap_or("text").into(),
                    excerpt: None,
                }),
                _ => self.problem(
                    key,
                    "BAD-RANGE",
                    "Repair the legacy code.src, code.file or code.lines locator.",
                ),
            }
        }
        if role(card) == Some("computation") && ranges.is_empty() {
            self.problem(
                key,
                "NO-RANGE",
                "Declare at least one source range on this computational step.",
            );
        }
        for mut range in ranges {
            let range_key = format!("range:{id}/{}", range.id);
            if !ID.is_match(&range.id) || self.nodes.contains_key(&range_key) {
                self.problem(
                    key,
                    "BAD-RANGE-ID",
                    format!("Use unique kebab-case range IDs: {}", range.id),
                );
                continue;
            }
            let mut node = Node {
                kind: "range".into(),
                title: range.id.clone(),
                fields: BTreeMap::from([("locator".into(), revision(&range)?)]),
                ..Node::default()
            };
            let loaded = (|| -> Result<()> {
                ensure!(
                    !range.language.trim().is_empty(),
                    "Supply a language label."
                );
                let path = source_path(root, &range.src, &range.file)?;
                node.path = Some(portable_path(path.strip_prefix(&root.path)?));
                let excerpt = SourceText::cache(sources, path)?.excerpt(&range)?;
                node.fields.insert("source_text".into(), hash(excerpt));
                range.excerpt = Some(excerpt.to_owned());
                Ok(())
            })();
            self.edge(key, &range_key, "ranges", true);
            self.edge(&range_key, &card_key(&range.src), "src", true);
            queue.insert(range.src.clone());
            node.range = Some(range);
            self.nodes.insert(range_key.clone(), node);
            if let Err(error) = loaded {
                self.problem(&range_key, "BROKEN-RANGE", format!("{error:#}"));
            }
        }
        Ok(())
    }

    fn problem(&mut self, key: &str, code: &'static str, message: impl Into<String>) {
        let message = message.into();
        let node = self.nodes.get_mut(key).expect("known diagnostic node");
        node.broken = true;
        node.reasons.push(message.clone());
        self.diagnostics.push(Diagnostic {
            code,
            node: key.into(),
            message,
        });
    }

    fn edge(&mut self, from: &str, to: &str, field: &str, dependency: bool) {
        self.edges.insert(Edge {
            from: from.into(),
            to: to.into(),
            field: field.into(),
            dependency,
        });
    }

    pub fn has_errors(&self) -> bool {
        self.nodes.values().any(|node| node.broken)
            || self
                .route_diagnostics
                .iter()
                .any(|issue| issue.level == check::Level::Err)
    }

    pub(super) fn node(&self, key: &str) -> Result<&Node> {
        self.nodes
            .get(key)
            .with_context(|| format!("METHOD-NODE: unknown node {key}"))
    }

    fn evaluate(&mut self) -> Result<()> {
        let mut remaining = BTreeMap::new();
        let mut ready = VecDeque::new();
        for key in self.nodes.keys() {
            let count = self.dependencies.get(key).map_or(0, BTreeSet::len);
            if count == 0 {
                ready.push_back(key.clone());
            } else {
                remaining.insert(key.clone(), count);
            }
        }
        let mut versions = Fields::new();
        while let Some(key) = ready.pop_front() {
            let dependencies = self.dependencies.get(&key).into_iter().flatten();
            let observed = Observation {
                fields: self.nodes[&key].fields.clone(),
                dependencies: dependencies
                    .clone()
                    .map(|id| (id.clone(), versions[id].clone()))
                    .collect(),
            };
            let waiting = dependencies
                .filter(|id| self.nodes[*id].state != "current")
                .cloned()
                .collect::<Vec<_>>();
            let node = self.nodes.get_mut(&key).expect("known dependency node");
            let previous = self.reviews.nodes.get(&key);
            node.freshness = match previous {
                None => "unreviewed",
                Some(previous) if previous == &observed && waiting.is_empty() && !node.broken => {
                    "current"
                }
                Some(_) => "stale",
            };
            if let Some(previous) = previous {
                changes(
                    &mut node.reasons,
                    &previous.fields,
                    &observed.fields,
                    "Changed ",
                );
                changes(
                    &mut node.reasons,
                    &previous.dependencies,
                    &observed.dependencies,
                    "Changed dependency ",
                );
            }
            node.reasons
                .extend(waiting.iter().map(|id| format!("Recheck dependency {id}.")));
            if node.broken {
                node.next("broken", "repair");
            } else if node.run_state.is_some_and(|state| state != "ok") {
                let state = node.run_state.unwrap_or_default();
                let action = if state == "unconfigured" {
                    "configure_run"
                } else {
                    "preview_and_approve_run"
                };
                node.next("needs_run", action);
                node.reasons.push(format!("Saved run state: {state}."));
            } else if !waiting.is_empty() {
                node.next("blocked", "recheck_dependencies");
            } else if previous.is_none() {
                node.next("unreviewed", "review");
                node.reasons
                    .push("No review is recorded for this node.".into());
            } else if previous != Some(&observed) {
                node.next("stale", "review");
            } else {
                node.state = "current";
            }
            versions.insert(key.clone(), revision(&observed)?);
            self.observations.insert(key.clone(), observed);
            for id in self.dependents.get(&key).into_iter().flatten() {
                let count = remaining.get_mut(id).expect("dependent still waiting");
                *count -= 1;
                if *count == 0 {
                    remaining.remove(id);
                    ready.push_back(id.clone());
                }
            }
            self.order.push(key);
        }
        for cycle in dependency_cycles(&remaining, &self.dependencies, &self.dependents) {
            let message = format!(
                "Break the dependency cycle among {}. Remove or redirect an edge within this group.",
                cycle.join(", ")
            );
            for id in &cycle {
                self.problem(id, "DEPENDENCY-CYCLE", &message);
            }
        }
        for key in remaining.into_keys() {
            let node = self.nodes.get_mut(&key).expect("unresolved node");
            node.freshness = if self.reviews.nodes.contains_key(&key) {
                "stale"
            } else {
                "unreviewed"
            };
            if node.broken {
                node.next("broken", "repair");
            } else {
                node.next("blocked", "recheck_dependencies");
                node.reasons
                    .push("A dependency reaches a cycle. See DEPENDENCY-CYCLE.".into());
            }
            self.order.push(key);
        }
        Ok(())
    }

    pub(super) fn report(&self, layout: layout::Layout, focus: Option<&str>) -> Result<Value> {
        let impact = focus
            .map(|key| -> Result<_> {
                self.node(key)?;
                Ok(json!({
                    "node": key,
                    "prerequisites": reachable(&self.dependencies, key),
                    "dependents": reachable(&self.dependents, key),
                }))
            })
            .transpose()?;
        let recheck = self
            .order
            .iter()
            .filter(|key| self.nodes[*key].action.is_some())
            .collect::<Vec<_>>();
        let route_diagnostics = self.route_diagnostics.iter().map(|issue| json!({
            "severity": issue.level.label(), "code": issue.code, "id": issue.id, "message": issue.message,
        })).collect::<Vec<_>>();
        Ok(json!({
            "version": 1, "revision": self.revision, "layout": layout,
            "nodes": self.nodes, "edges": self.edges, "diagnostics": self.diagnostics,
            "route_diagnostics": route_diagnostics, "impact": impact, "recheck": recheck,
        }))
    }

    pub(super) fn review(&mut self, keys: &[&str], expected: &str) -> Result<Value> {
        expect_revision(expected, &self.revision)?;
        let requested: BTreeSet<_> = keys.iter().copied().collect();
        for &key in &requested {
            let node = self.node(key)?;
            ensure!(
                !node.broken && self.observations.contains_key(key),
                "METHOD-REVIEW: repair {key} before review"
            );
            ensure!(
                node.run_state.is_none_or(|state| state == "ok"),
                "METHOD-REVIEW: obtain a current saved run for {key} before review"
            );
        }
        let mut selected = Vec::new();
        for key in &self.order {
            if !requested.contains(key.as_str()) {
                continue;
            }
            for dep in self.dependencies.get(key).into_iter().flatten() {
                ensure!(
                    self.nodes[dep].state == "current" || selected.contains(&dep.as_str()),
                    "METHOD-REVIEW: recheck dependency {dep} before {key}"
                );
            }
            selected.push(key.as_str());
        }
        for &key in &selected {
            let observation = self
                .observations
                .remove(key)
                .expect("reviewable observation");
            self.reviews.nodes.insert(key.into(), observation);
        }
        let changed = write(
            &self.review_path,
            &serde_json::to_string_pretty(&self.reviews)?,
        )?;
        Ok(json!({"reviewed": selected, "changed": changed}))
    }

    pub fn warnings(&self) -> impl Iterator<Item = String> + '_ {
        self.diagnostics
            .iter()
            .map(|issue| format!("{} {}: {}", issue.code, issue.node, issue.message))
    }

    pub fn has_card(&self, id: &str) -> bool {
        self.nodes.contains_key(&card_key(id))
    }

    pub fn html(&self, page: &mut String) -> Result<()> {
        page.push_str("<section id=\"method-verification\"><h2>検証と再確認</h2>");
        for (key, node) in &self.nodes {
            let target = escape(key);
            let title = escape(&node.title);
            let state = node.state;
            write!(page, "<article class=\"card\" id=\"{target}\" data-method-state=\"{state}\"><h3>{title}</h3><p><code>{target}</code> · {state}")?;
            if let Some(role) = &node.role {
                write!(page, " · {}", escape(role))?;
            }
            if let Some(id) = key.strip_prefix("card:").filter(|_| node.path.is_some()) {
                write!(page, " · <a href=\"#c-{}\">カード本文</a>", escape(id))?;
            }
            if let Some(action) = node.action {
                write!(page, " · {action}")?;
            }
            page.push_str("</p>");
            if let Some(range) = &node.range {
                let [first, last] = range.lines;
                write!(
                    page,
                    "<p>{} · <code>{}</code> · {first}–{last}</p>",
                    escape(&range.language),
                    escape(node.path.as_deref().unwrap_or(&range.file))
                )?;
                if let Some(excerpt) = &range.excerpt {
                    write!(page, "<pre><code>{}</code></pre>", escape(excerpt))?;
                }
            }
            if !node.reasons.is_empty() {
                page.push_str("<ul>");
                for reason in &node.reasons {
                    write!(page, "<li>{}</li>", escape(reason))?;
                }
                page.push_str("</ul>");
            }
            for edge in &self.edges {
                let (arrow, other) = if edge.from == *key {
                    ("→", &edge.to)
                } else if edge.to == *key {
                    ("←", &edge.from)
                } else {
                    continue;
                };
                let other = escape(other);
                write!(
                    page,
                    "<p class=\"meta\">{} {arrow} <a href=\"#{other}\">{other}</a></p>",
                    escape(&edge.field)
                )?;
            }
            page.push_str("</article>");
        }
        page.push_str("</section>");
        Ok(())
    }
}

fn card_key(id: &str) -> String {
    format!("card:{id}")
}

fn source_directory(root: &Root, src: &str) -> Result<PathBuf> {
    let source = root
        .card(src)
        .filter(|source| source.kind() == "source")
        .with_context(|| format!("Missing source card {src}. Repair src."))?;
    let directory = source
        .get("code_root")
        .as_str()
        .context("Set code_root on the source card.")?;
    let path = if directory == "." {
        root.path.clone()
    } else {
        scoped(&root.path, directory)?
    };
    ensure!(
        path.is_dir(),
        "Restore code_root {directory} or repair source card {src}."
    );
    Ok(path)
}

fn source_path(root: &Root, src: &str, file: &str) -> Result<PathBuf> {
    scoped(&source_directory(root, src)?, file)
}

pub(in crate::research_harness::native::method) fn range_fingerprints(
    root: &Root,
    card: &Card,
) -> Result<String> {
    let config = card.get("ranges");
    let mut files = SourceFiles::new();
    let fingerprints = sequence(config)
        .map(|row| {
            let range: Range = serde_yaml::from_value(row.clone()).ok()?;
            let path = source_path(root, &range.src, &range.file).ok()?;
            let excerpt = SourceText::cache(&mut files, path)
                .ok()?
                .excerpt(&range)
                .ok()?;
            Some(hash(excerpt))
        })
        .collect::<Vec<_>>();
    revision(&(config, fingerprints))
}

fn run_observation(root: &Root, id: &str, card: &Card) -> Result<(&'static str, Fields)> {
    ensure!(ID.is_match(id), "Invalid run ID {id}.");
    super::super::run::arguments(card.get("command"))
        .context("Set a valid command on the run card.")?;
    let mut fields = Fields::new();
    let source = card
        .get("src")
        .as_str()
        .context("Set src on the run card.")?;
    let directory = source_directory(root, source)?;
    let cwd = card.get("cwd").as_str().unwrap_or(".");
    if cwd != "." {
        let working = scoped(&directory, cwd)?;
        ensure!(
            working.is_dir(),
            "Restore cwd {cwd} or update the run card."
        );
    }
    for file in card.refs("files") {
        let input = scoped(&directory, file)?;
        let digest =
            hash(text(&input, EDIT_LIMIT).with_context(|| {
                format!("Restore input {file} or update files on the run card.")
            })?);
        fields.insert(format!("run input {file}"), digest);
    }
    let path = scoped(&root.path, &format!("runs/{id}.json"))?;
    if !path.try_exists()? {
        return Ok(("missing", fields));
    }
    let record = text(&path, EDIT_LIMIT)?;
    let value = serde_json::from_str(&record).context("Repair or restore the saved run record.")?;
    fields.insert("run record".into(), hash(record));
    Ok((root.run_state(card, &value)?, fields))
}

fn changes(reasons: &mut Vec<String>, before: &Fields, after: &Fields, label: &str) {
    for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        if before.get(key) != after.get(key) {
            reasons.push(format!("{label}{key}."));
        }
    }
}

// Find strongly connected components in the unresolved dependency subgraph.
fn dependency_cycles(
    remaining: &BTreeMap<String, usize>,
    dependencies: &BTreeMap<String, BTreeSet<String>>,
    dependents: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<Vec<String>> {
    let mut visited = BTreeSet::new();
    let mut finished = Vec::new();
    for start in remaining.keys() {
        let mut stack = vec![(start, false)];
        while let Some((id, done)) = stack.pop() {
            if done {
                finished.push(id);
            } else if visited.insert(id) {
                stack.push((id, true));
                stack.extend(
                    dependencies[id]
                        .iter()
                        .filter(|dep| remaining.contains_key(*dep))
                        .map(|dep| (dep, false)),
                );
            }
        }
    }

    visited.clear();
    let mut cycles = Vec::new();
    for start in finished.into_iter().rev() {
        let mut stack = vec![start];
        let mut component = Vec::new();
        while let Some(id) = stack.pop() {
            if visited.insert(id) {
                component.push(id.clone());
                stack.extend(
                    dependents
                        .get(id)
                        .into_iter()
                        .flatten()
                        .filter(|dep| remaining.contains_key(*dep)),
                );
            }
        }
        if component.len() > 1 || dependencies[start].contains(start) {
            component.sort();
            cycles.push(component);
        }
    }
    cycles
}

fn reachable(graph: &BTreeMap<String, BTreeSet<String>>, start: &str) -> Vec<String> {
    let mut seen = BTreeSet::from([start.to_owned()]);
    let mut queue = VecDeque::from([start]);
    while let Some(key) = queue.pop_front() {
        for next in graph.get(key).into_iter().flatten() {
            if seen.insert(next.clone()) {
                queue.push_back(next);
            }
        }
    }
    seen.remove(start);
    seen.into_iter().collect()
}
