//! Read legacy routes without rewriting the route, pool cards or ownership.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde_yaml::Value;

use super::{course, workspace_paths, DeckConfig, Graph};

pub(super) struct Route {
    pub slug: String,
    pub layout: Value,
    pub revision: String,
    pub revisions: BTreeMap<String, String>,
    pub sections: Vec<course::BookSection>,
    pub order: Vec<String>,
    pub graph: Graph,
    pub metadata: BTreeMap<String, Value>,
    pub omitted_proofs: BTreeSet<String>,
    aliases: BTreeMap<String, String>,
}

pub(super) fn card_aliases<'a>(fields: &'a Value, id: &str) -> Result<Vec<&'a str>> {
    if fields["aliases"].is_null() {
        return Ok(Vec::new());
    }
    fields["aliases"]
        .as_sequence()
        .with_context(|| format!("invalid aliases for {id}"))?
        .iter()
        .map(|alias| {
            alias
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .with_context(|| format!("invalid alias for {id}"))
        })
        .collect()
}

impl Route {
    pub fn load(workspace: &Path, deck: &Path, cfg: &mut DeckConfig, slug: &str) -> Result<Self> {
        let mut routes = Vec::new();
        visit(
            workspace,
            deck,
            slug,
            &mut BTreeSet::new(),
            &mut BTreeSet::new(),
            &mut routes,
        )?;
        let mut ordered = Vec::new();
        let mut order = Vec::new();
        cfg.dirs = vec!["pool".into()];
        for (name, layout, _) in &routes {
            cfg.dirs
                .push(PathBuf::from("route").join(name).join("card"));
            cfg.dirs
                .push(PathBuf::from("route").join(name).join("cards"));
            order.push(name.clone());
            // A wrapper route may consist entirely of included outlines.
            if let Some(sections) = layout.get("sections") {
                let sections = sections
                    .as_sequence()
                    .with_context(|| format!("invalid sections in route {name}"))?;
                for mut section in sections.iter().cloned() {
                    if let Some(id) = section.get("id").and_then(Value::as_str).map(str::to_owned) {
                        if section["key"].is_null() {
                            section["key"] = Value::String(id);
                        }
                    }
                    ordered.push(section);
                }
            } else {
                ensure!(
                    layout["includes"]
                        .as_sequence()
                        .is_some_and(|v| !v.is_empty()),
                    "missing sections in route {name}"
                );
            }
        }
        // Assign distinct section keys across the entire included outline.
        // Preserve the selected route's original items and alias spellings in layout.
        let mut metadata = BTreeMap::new();
        let mut revisions = BTreeMap::new();
        let graph = Graph::load_cards_with_parser(
            deck,
            &cfg.dirs,
            Some(workspace),
            true,
            |root, path, text| {
                let Some((front, body)) = crate::split_frontmatter(text) else {
                    return Ok(None);
                };
                workspace_paths::resolve(workspace, root, path.strip_prefix(root)?)?;
                let fields = card_fields(front)?;
                let tex_dir = path.parent().filter(|_| path.ends_with("card.md"));
                // Old exercise cards use a list of source records in `from`. Keep it
                // in the original metadata, separate from a lecture's single origin.
                let mut card = if fields["kind"] == "A5"
                    && fields["from"].as_sequence().is_some_and(|items| {
                        items
                            .iter()
                            .all(|item| item["src"].as_str().is_some_and(|src| !src.is_empty()))
                    }) {
                    let mut shared = fields.clone();
                    shared.as_mapping_mut().unwrap().remove("from");
                    crate::card_from_front(
                        root,
                        path,
                        text,
                        tex_dir,
                        front,
                        body,
                        serde_yaml::from_value(shared)?,
                    )?
                } else {
                    crate::parse_card_with_tex(root, path, text, tex_dir)?
                };
                ensure!(
                    fields["id"].as_str() == Some(card.id.as_str()),
                    "invalid pool card id"
                );
                if card.statement.is_none() {
                    card.statement = crate::markdown::section(text, body, "本文")
                        .or_else(|| crate::markdown::section(text, body, "Body (imported text)"))
                        .or_else(|| crate::markdown::section(text, body, "Body"));
                }
                if card.proof.is_none() {
                    card.proof = crate::markdown::section(text, body, "証明");
                }
                revisions.insert(card.id.clone(), super::pool::digest(text.as_bytes()));
                metadata.insert(card.id.clone(), fields);
                Ok(Some(card))
            },
        )?;
        if let Some(problem) = graph.diagnostics.first() {
            anyhow::bail!("{}: {}", problem.path.display(), problem.message);
        }
        let mut aliases = BTreeMap::new();
        for (id, fields) in &metadata {
            for alias in card_aliases(fields, id)? {
                // import_tex.py can include the canonical label as an alias.
                if alias == id {
                    continue;
                }
                ensure!(
                    aliases.insert(alias.to_owned(), id.clone()).is_none(),
                    "ambiguous book alias {alias}"
                );
            }
        }
        for alias in aliases.keys() {
            ensure!(
                !graph.cards.contains_key(alias),
                "ambiguous book alias {alias}"
            );
        }
        let (sections, omitted_proofs) = placements(ordered, &metadata, &aliases, &graph)?;
        let (slug, layout, revision) = routes.pop().context("missing selected route")?;
        Ok(Self {
            slug,
            layout,
            revision,
            revisions,
            sections,
            order,
            graph,
            metadata,
            omitted_proofs,
            aliases,
        })
    }

    pub fn canonical<'a>(&'a self, name: &'a str) -> &'a str {
        self.aliases.get(name).map_or(name, String::as_str)
    }
}

// YAML 1.2 reads some plain hexadecimal fingerprints (e.g. 12345e23)
// as floats. Recover the original scalar, never stringify a rounded number.
// Explicit integer, nested and malformed values still fail normal validation.
fn card_fields(front: &str) -> Result<Value> {
    let mut fields: Value = serde_yaml::from_str(front)?;
    if let Some(map) = fields.get_mut("anchors").and_then(Value::as_mapping_mut) {
        if map.values().any(Value::is_f64) {
            #[derive(serde::Deserialize)]
            struct Exact {
                anchors: BTreeMap<String, String>,
            }
            // Only selected cards must pass fingerprint validation. Preserve
            // malformed metadata so the reader can report its owning card.
            let Ok(exact) = serde_yaml::from_str::<Exact>(front) else {
                return Ok(fields);
            };
            for (key, value) in map.iter_mut() {
                if !value.is_f64() {
                    continue;
                }
                let Some(raw) = key.as_str().and_then(|id| exact.anchors.get(id)) else {
                    continue;
                };
                if raw.len() == 8
                    && raw.contains('e')
                    && raw.bytes().all(|b| b == b'e' || b.is_ascii_digit())
                {
                    *value = Value::String(raw.clone());
                }
            }
        }
    }
    Ok(fields)
}

fn placements(
    mut sections: Vec<Value>,
    metadata: &BTreeMap<String, Value>,
    aliases: &BTreeMap<String, String>,
    graph: &Graph,
) -> Result<(Vec<course::BookSection>, BTreeSet<String>)> {
    let canonical = |id: &str| aliases.get(id).cloned().unwrap_or_else(|| id.to_owned());
    let split_claim = |id: &str| {
        metadata
            .get(id)
            .and_then(|fields| fields["kind"].as_str())
            .is_some_and(|kind| matches!(kind, "A1" | "A2" | "A5"))
    };
    // Older books can leave owner unset when there is exactly one
    // supporting proof. This is a reading choice, never an edit grant.
    let mut proofs = BTreeMap::<String, Vec<(&str, Option<bool>)>>::new();
    for (id, fields) in metadata {
        if fields["kind"] == "A3" {
            if let Some(claim) = fields["proves"].as_str() {
                let flag = if fields["owner"].is_null() {
                    None
                } else {
                    Some(fields["owner"].as_bool().unwrap_or(false))
                };
                proofs.entry(canonical(claim)).or_default().push((id, flag));
            }
        }
    }
    let owner = |id: &str| {
        let candidates = proofs.get(id)?;
        if let [(only, None)] = candidates.as_slice() {
            // An imported inline proof, even a blank one, is not a request
            // to choose a separate proof. Only infer for split A2 cards.
            let card = graph.cards.get(id)?;
            let mut conclusion = false;
            if card.kind != "A2" || card.proof.is_some() {
                return None;
            }
            for (name, body) in crate::markdown::card_sections(&card.body) {
                match name {
                    "証明" | "Proof" | "本文" | "Body" => return None,
                    "結論" | "Conclusion" => conclusion = !body.trim().is_empty(),
                    _ => {}
                }
            }
            return conclusion.then(|| (*only).to_owned());
        }
        let mut owners = candidates.iter().filter(|(_, flag)| *flag == Some(true));
        let first = owners.next()?.0;
        owners.next().is_none().then(|| first.to_owned())
    };
    let rows = |item: &Value| {
        let claim = item
            .as_str()
            .or_else(|| item["card"].as_str())
            .map(canonical);
        let deferred = item["proof_of"].as_str().map(canonical);
        let proof = item["proof"].as_str();
        let explicit = match (&claim, &deferred, proof) {
            (_, Some(id), _) if split_claim(id) => owner(id),
            (_, Some(id), _) => owner(id).or_else(|| Some(id.clone())),
            (None, None, Some(proof)) => Some(canonical(proof)),
            (Some(id), None, Some(proof))
                if split_claim(id) && !matches!(proof, "omit" | "later" | "owner" | "appendix") =>
            {
                Some(canonical(proof))
            }
            _ => None,
        };
        (claim, explicit)
    };
    let explicitly_placed: BTreeSet<_> = sections
        .iter()
        .flat_map(|section| section["items"].as_sequence().into_iter().flatten())
        .flat_map(|item| {
            let (claim, proof) = rows(item);
            [claim, proof].into_iter().flatten()
        })
        .collect();
    let mut implicit = BTreeSet::new();
    let mut omit = BTreeSet::new();
    let mut read = BTreeSet::new();
    for section in &mut sections {
        let Some(items) = section.get("items").and_then(Value::as_sequence) else {
            continue;
        };
        let mut placed = Vec::new();
        for item in items {
            let (claim, explicit) = rows(item);
            if let Some(target) = item["proof_of"].as_str() {
                ensure!(
                    explicit.is_some(),
                    "unresolved owner for deferred proof of {target}"
                );
            }
            if let (Some(id), Some(proof)) = (&claim, &explicit) {
                ensure!(
                    proofs.get(id).is_some_and(|choices| choices
                        .iter()
                        .any(|(candidate, _)| *candidate == proof.as_str())),
                    "card {proof} does not prove {id}"
                );
            }
            let mut automatic = None;
            if let Some(id) = claim {
                if split_claim(&id) {
                    match item["proof"].as_str().unwrap_or("owner") {
                        "omit" => {
                            omit.insert(id.clone());
                        }
                        "appendix" => {}
                        "owner" => {
                            read.insert(id.clone());
                            automatic = owner(&id).filter(|proof| {
                                !explicitly_placed.contains(proof) && implicit.insert(proof.clone())
                            });
                        }
                        _ => {
                            read.insert(id.clone());
                        }
                    }
                }
                placed.push(Value::String(id));
            }
            placed.extend(explicit.or(automatic).map(Value::String));
        }
        section["items"] = Value::Sequence(placed);
    }
    omit.retain(|id| !read.contains(id));
    let mut outline = Value::Mapping(Default::default());
    outline["sections"] = Value::Sequence(sections);
    Ok((course::sections_in(&outline)?, omit))
}

fn visit(
    workspace: &Path,
    deck: &Path,
    name: &str,
    active: &mut BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    routes: &mut Vec<(String, Value, String)>,
) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_')),
        "invalid route slug"
    );
    if seen.contains(name) {
        return Ok(());
    }
    ensure!(active.len() < 64, "book route nesting exceeds 64");
    ensure!(active.insert(name.to_owned()), "cyclic book route {name}");
    let relative = Path::new("route").join(name).join("route.yaml");
    let path = workspace_paths::resolve(workspace, deck, &relative)?;
    let text = fs::read_to_string(path).with_context(|| format!("cannot read route {name}"))?;
    let layout: Value =
        serde_yaml::from_str(&text).with_context(|| format!("cannot parse route {name}"))?;
    ensure!(layout.is_mapping(), "invalid book route {name}");
    if let Some(includes) = layout.get("includes") {
        for included in includes
            .as_sequence()
            .context("expected an includes list")?
        {
            visit(
                workspace,
                deck,
                included.as_str().context("invalid book route include")?,
                active,
                seen,
                routes,
            )?;
        }
    }
    active.remove(name);
    seen.insert(name.to_owned());
    routes.push((
        name.to_owned(),
        layout,
        super::pool::digest(text.as_bytes()),
    ));
    Ok(())
}

/// A/B cards without an imported Body store prose in named sections. Keep the
/// actual ranges so that editorial notes or a proof technique between sections
/// never appear inside a quoted passage.
pub(super) fn structured_parts(card: &crate::Card, deck: &Path) -> Option<Vec<super::ExcerptPart>> {
    let headings: &[(&str, &str, &str)] = match card.kind.as_str() {
        "A1" => &[
            ("definition", "定義", "Definition"),
            ("premise", "前提", "Premises"),
            ("notation", "記法", "Notation"),
            ("caution", "注意", "Caution"),
        ],
        "A2" => &[
            ("hypotheses", "仮定", "Hypotheses"),
            ("conclusion", "結論", "Conclusion"),
            ("quantifiers", "量化子", "Quantifiers"),
            ("boundary", "境界の場合", "Boundary cases"),
            ("remarks", "備考", "Remarks"),
            ("application", "使いどころ", "When to use it"),
        ],
        "A3" => &[
            ("plan", "方針", "Plan"),
            ("steps", "段階", "Steps"),
            ("boundary-check", "境界の場合の確認", "Boundary check"),
            ("used-hyps", "使った仮定", "Hypotheses used"),
            ("overview", "証明の概略", "Proof outline"),
        ],
        "A4" => &[
            ("setting", "設定", "Setting"),
            ("verification", "確認", "Verification"),
            ("lesson", "何が分かるか", "What it shows"),
        ],
        "A5" => &[
            ("question", "問", "Question"),
            ("solution", "解答", "Solution"),
            ("uses", "使う主張", "Claims used"),
        ],
        "A6" => &[
            ("convention", "規約", "Convention"),
            ("scope", "適用範囲", "Scope"),
            ("exceptions", "例外の宣言のしかた", "Declaring exceptions"),
        ],
        "B1" => &[
            ("question", "問い", "Question"),
            ("why", "なぜ自然か", "Why natural"),
            ("leads", "次に導くもの", "Leads to"),
        ],
        "B2" => &[
            ("done", "済んだこと", "Done"),
            ("missing", "足りないこと", "Missing"),
            ("next", "次にすること", "Next"),
        ],
        "B3" => &[
            ("later", "後で示すこと", "To be shown later"),
            ("no-use", "今は使わない旨", "Not used yet"),
        ],
        "B4" => &[
            ("established", "確立したこと", "Established"),
            ("left", "残ったこと", "Left open"),
        ],
        "B5" => &[
            ("endpoint", "問いと終点", "Question and endpoint"),
            ("known", "前提とする既知事実", "Assumed known results"),
            ("conventions", "規約", "Conventions"),
            ("reader", "想定する読者", "Intended reader"),
        ],
        _ => return None,
    };
    let mut sections = crate::markdown::card_sections(&card.body).peekable();
    sections.peek()?;
    let mut result = vec![];
    for (name, body) in sections {
        if let Some(&(part, _, _)) = headings
            .iter()
            .find(|(_, ja, en)| name == *ja || name == *en)
        {
            let text = body.trim();
            let offset = text.as_ptr() as usize - card.body.as_ptr() as usize;
            let line =
                card.body_line + card.body[..offset].bytes().filter(|&b| b == b'\n').count() as u64;
            result.extend(super::excerpt_part(part, deck.join(&card.path), line, text));
        }
    }
    Some(result)
}
