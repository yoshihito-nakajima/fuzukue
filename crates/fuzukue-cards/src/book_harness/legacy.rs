//! Read legacy routes without rewriting the route, pool cards or ownership.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde_yaml::Value;

use super::{course, load_cards, workspace_paths, DeckConfig, Graph};

pub(super) struct Route {
    pub slug: String,
    pub layout: Value,
    pub revision: String,
    pub revisions: BTreeMap<String, String>,
    pub sections: Vec<course::BookSection>,
    pub order: Vec<String>,
    pub graph: Graph,
    pub metadata: BTreeMap<String, Value>,
    aliases: BTreeMap<String, String>,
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
        let mut outline = Value::Mapping(Default::default());
        outline["sections"] = Value::Sequence(ordered);
        let mut sections = course::sections_in(&outline)?;
        let mut graph = load_cards(workspace, deck, cfg)?;
        let mut aliases = BTreeMap::new();
        let mut metadata = BTreeMap::new();
        let mut revisions = BTreeMap::new();
        for (id, card) in &mut graph.cards {
            let path = workspace_paths::resolve(workspace, deck, &card.path)?;
            let text = fs::read_to_string(path)?;
            revisions.insert(id.clone(), super::pool::digest(text.as_bytes()));
            let (front, body) =
                crate::split_frontmatter(&text).context("missing pool card metadata")?;
            let fields: Value = serde_yaml::from_str(front)?;
            ensure!(
                fields["id"].as_str() == Some(id.as_str()),
                "pool card changed: {id}"
            );
            if !fields["aliases"].is_null() {
                for alias in fields["aliases"]
                    .as_sequence()
                    .with_context(|| format!("invalid aliases for {id}"))?
                {
                    let alias = alias
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .with_context(|| format!("invalid alias for {id}"))?;
                    // import_tex.py includes the original label as an alias,
                    // even when that label already is the canonical ID.
                    if alias == id {
                        continue;
                    }
                    ensure!(
                        aliases.insert(alias.to_owned(), id.clone()).is_none(),
                        "ambiguous book alias {alias}"
                    );
                }
            }
            if card.statement.is_none() {
                card.statement = crate::markdown::section(&text, body, "本文")
                    .or_else(|| crate::markdown::section(&text, body, "Body (imported text)"))
                    .or_else(|| crate::markdown::section(&text, body, "Body"));
            }
            if card.proof.is_none() {
                card.proof = crate::markdown::section(&text, body, "証明");
            }
            metadata.insert(id.clone(), fields);
        }
        for alias in aliases.keys() {
            ensure!(
                !graph.cards.contains_key(alias),
                "ambiguous book alias {alias}"
            );
        }
        for section in &mut sections {
            let mut seen = BTreeSet::new();
            section.cards.retain_mut(|id| {
                if let Some(target) = aliases.get(id) {
                    id.clone_from(target);
                }
                seen.insert(id.clone())
            });
        }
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
            aliases,
        })
    }

    pub fn canonical<'a>(&'a self, name: &'a str) -> &'a str {
        self.aliases.get(name).map_or(name, String::as_str)
    }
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
