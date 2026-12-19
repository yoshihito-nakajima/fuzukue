//! Slide Harness v1. Resolve a content document and an ordered view against a
//! pinned Study, then project into the ordinary editable deck. No file access.
mod layout;
mod refresh;

pub use refresh::refresh;

use super::{Deck, Evidence, Item, Slide};
use crate::study::embedded;
use anyhow::{ensure, Context, Result};
use layout::Layout;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SPEC: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    version: u8,
    id: String,
    title: String,
    study_id: String,
    study_sha256: String,
    #[serde(default)]
    figures: Vec<Figure>,
    slides: Vec<Page>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    version: u8,
    id: String,
    slides: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    id: String,
    title: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    visual: Option<Visual>,
    fields: Vec<Field>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    id: String,
    role: String,
    label: String,
    state: State,
    #[serde(default)]
    text: String,
    #[serde(default)]
    read: Read,
    #[serde(default)]
    refs: Vec<Reference>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum State {
    Observed,
    Inferred,
    Unknown,
}

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Read {
    #[default]
    Authored,
    Original,
    Translation,
    Commentary,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    section: String,
    #[serde(default)]
    figure: String,
    #[serde(default)]
    panel: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Visual {
    figure: String,
    #[serde(default)]
    panel: String,
    #[serde(default)]
    marks: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Figure {
    id: String,
    section: String,
    file: String,
    sha256: String,
    permitted: bool,
    rights: String,
    #[serde(default)]
    panels: BTreeMap<String, [f64; 4]>,
    #[serde(default)]
    marks: Vec<Mark>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    id: String,
    kind: String,
    bounds: [f64; 4],
    #[serde(default)]
    text: String,
}

fn parse<T: DeserializeOwned>(input: &str) -> Result<T> {
    ensure!(input.len() <= MAX_SPEC, "harness input exceeds 1 MiB");
    super::budget(input)?;
    super::unique::check(input)?;
    let mut value: Value = serde_json::from_str(input)?;
    // Serde structs also accept positional arrays. Keep named inputs explicit,
    // including the optional visual, so null cannot silently remove a figure.
    fn check(v: &Value, field: &str, parent: &str) -> Result<()> {
        match v {
            Value::Null => anyhow::bail!("omit optional fields instead of null"),
            Value::Array(a) => {
                ensure!(
                    parent == "panels"
                        || matches!(
                            field,
                            "figures" | "slides" | "marks" | "fields" | "refs" | "rect" | "bounds"
                        ),
                    "unexpected positional array at {field}"
                );
                for item in a {
                    check(item, "", field)?;
                }
            }
            Value::Object(o) => {
                for (key, value) in o {
                    check(value, key, field)?;
                }
            }
            _ => (),
        }
        Ok(())
    }
    ensure!(value.is_object(), "expected a JSON object");
    check(&value, "", "")?;
    let spec = T::deserialize(&value)?;
    // A filename is only ever consumed through enrich's restricted resolver.
    if let Some(figures) = value.get_mut("figures").and_then(Value::as_array_mut) {
        for figure in figures {
            figure
                .as_object_mut()
                .context("expected figure object")?
                .remove("file");
        }
    }
    embedded::check_text(&value)?;
    Ok(spec)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn key(id: &str) -> Result<()> {
    ensure!(
        (1..=96).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "expected a stable ID with 1–96 ASCII letters, digits, dots, hyphens or underscores"
    );
    Ok(())
}

fn index<'a, T>(entries: &'a [T], id: impl Fn(&T) -> &str) -> Result<BTreeMap<&'a str, &'a T>> {
    let mut by_id = BTreeMap::new();
    for entry in entries {
        let name = id(entry);
        key(name)?;
        ensure!(by_id.insert(name, entry).is_none(), "duplicate ID {name}");
    }
    Ok(by_id)
}

type Figures<'a> = BTreeMap<&'a str, &'a Figure>;

impl Reference {
    fn validate(&self, figures: &Figures, sections: &BTreeSet<&str>) -> Result<()> {
        ensure!(
            sections.contains(self.section.as_str()),
            "missing Study section {:?}; fix refs or restore the reviewed section",
            self.section
        );
        if self.figure.is_empty() {
            ensure!(self.panel.is_empty(), "panel requires figure");
        } else {
            let fig = figure(figures, &self.figure, &self.panel)?;
            ensure!(
                fig.section == self.section,
                "figure {} belongs to section {}",
                fig.id,
                fig.section
            );
        }
        Ok(())
    }
}

fn figure<'a>(figures: &Figures<'a>, id: &str, panel: &str) -> Result<&'a Figure> {
    let fig = figures
        .get(id)
        .with_context(|| format!("missing figure {id}"))?;
    ensure!(
        panel.is_empty() || fig.panels.contains_key(panel),
        "missing figure {id} panel {panel}"
    );
    Ok(fig)
}

impl Field {
    fn validate(&self, figures: &Figures, sections: &BTreeSet<&str>) -> Result<()> {
        key(&self.role)?;
        ensure!(!self.label.trim().is_empty(), "missing field label");
        if self.state == State::Unknown {
            ensure!(
                self.read == Read::Authored && self.text.is_empty(),
                "unknown must stay blank; supply a state and references to fill it"
            );
        } else {
            ensure!(
                !self.refs.is_empty(),
                "missing evidence; add refs or mark unknown"
            );
            if self.read == Read::Authored {
                ensure!(
                    !self.text.trim().is_empty(),
                    "missing text; fill the field or mark unknown"
                );
            } else {
                ensure!(
                    self.text.is_empty() && self.refs.len() == 1,
                    "read requires exactly one reference and no authored text"
                );
            }
        }
        for reference in &self.refs {
            reference.validate(figures, sections)?;
        }
        Ok(())
    }
}

/// Resolve only the figures selected for display, using the same permission,
/// path, excerpt stripping and pixel checks as `slides enrich`.
fn evidence(
    pages: &[&Page],
    figures: &Figures,
    title: &str,
    study: &str,
    mut resolve: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Deck> {
    let mut include = BTreeSet::new();
    let mut visible = BTreeMap::new();
    let mut pins = BTreeMap::new();
    for page in pages {
        for field in &page.fields {
            include.extend(field.refs.iter().map(|r| &r.section));
        }
        if let Some(v) = &page.visual {
            let fig = figure(figures, &v.figure, &v.panel)?;
            include.insert(&fig.section);
            pins.insert(fig.file.as_str(), &fig.sha256);
            visible.entry(&fig.id).or_insert_with(|| json!({
                "section":fig.section, "file":fig.file, "permitted":fig.permitted, "rights":fig.rights
            }));
        }
    }
    ensure!(
        !include.is_empty(),
        "view needs at least one Study reference"
    );
    let map = json!({"version":1, "items":[], "include":include, "figures":visible.values().collect::<Vec<_>>()});
    super::enrich(Deck::new(title), study, &map.to_string(), |name| {
        let bytes = resolve(name)?;
        ensure!(
            &digest(&bytes) == pins[name],
            "stale figure {name}; review the pixels, panels and marks before updating sha256"
        );
        Ok(bytes)
    })
}

/// Pass an explicit directory-confined PNG/JPEG resolver, as for `deck::enrich`.
/// All three JSON documents are independent v1 data, not renderer presets.
pub fn compose(
    content: &str,
    study: &str,
    view: &str,
    layout: &str,
    resolve: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Deck> {
    let doc: Content = parse(content).context("content")?;
    let view: View = parse(view).context("view")?;
    let layout: Layout = parse(layout).context("layout")?;
    ensure!(
        doc.version == 1 && view.version == 1 && layout.version == 1,
        "expected content, view and layout version 1"
    );
    for id in [&doc.id, &view.id, &layout.id] {
        key(id)?;
    }
    layout
        .preflight()
        .with_context(|| format!("layout {}", layout.id))?;
    ensure!(!doc.title.trim().is_empty(), "missing content title");
    ensure!(
        doc.study_sha256 == digest(study.as_bytes()),
        "stale Study; review changed sources and rights before updating study_sha256"
    );
    let (study_id, sections) = crate::study::source_document(study)?;
    ensure!(study_id == doc.study_id, "wrong Study ID");
    let sections = sections
        .iter()
        .map(|s| s.id.as_str())
        .collect::<BTreeSet<_>>();
    let figures = index(&doc.figures, |f| &f.id).context("figures")?;
    let mut sources = BTreeSet::new();
    let mut files = BTreeMap::new();
    for fig in &doc.figures {
        ensure!(
            sections.contains(fig.section.as_str()),
            "figure {} missing section {}",
            fig.id,
            fig.section
        );
        ensure!(
            sources.insert(&fig.section),
            "use one figure per Study section: {}",
            fig.section
        );
        super::check_figure_name(&fig.file)?;
        ensure!(
            files
                .insert(&fig.file, &fig.sha256)
                .is_none_or(|pin| pin == &fig.sha256),
            "conflicting pins for {}",
            fig.file
        );
        fig.validate()
            .with_context(|| format!("figure {}", fig.id))?;
    }
    let all = index(&doc.slides, |s| &s.id).context("slides")?;
    for page in &doc.slides {
        ensure!(
            !page.title.trim().is_empty(),
            "missing title on {}",
            page.id
        );
        index(&page.fields, |f| &f.id).with_context(|| format!("slide {}", page.id))?;
        for field in &page.fields {
            field
                .validate(&figures, &sections)
                .with_context(|| format!("{}/{}", page.id, field.id))?;
        }
        if let Some(v) = &page.visual {
            let fig = figure(&figures, &v.figure, &v.panel)
                .with_context(|| format!("slide {}", page.id))?;
            let mut seen = BTreeSet::new();
            for id in &v.marks {
                ensure!(
                    seen.insert(id) && fig.marks.iter().any(|m| m.id == *id),
                    "{}: duplicate or missing mark {id} on {}",
                    page.id,
                    fig.id
                );
            }
        }
    }
    ensure!(
        (1..=super::MAX_SLIDES).contains(&view.slides.len()),
        "select 1–512 slides"
    );
    let mut pages = Vec::new();
    let mut seen = BTreeSet::new();
    let mut items = 0;
    for id in &view.slides {
        ensure!(seen.insert(id), "duplicate slide in view: {id}");
        let page = *all
            .get(id.as_str())
            .with_context(|| format!("view {} missing slide {id}", view.id))?;
        let count = 1 + page.fields.len() + page.visual.as_ref().map_or(0, |v| 2 + v.marks.len());
        items += count;
        ensure!(
            count <= 1024 && items <= super::MAX_ITEMS,
            "{id}: too many items; split the slide or view"
        );
        pages.push(page);
    }
    let mut deck = evidence(&pages, &figures, &doc.title, study, resolve)?;
    let evidence = super::read_evidence(&deck)?.context("missing Study")?;
    let mut remaining = super::MAX_JSON;
    for page in pages {
        let slide = layout
            .place(page, &figures, &evidence, &mut remaining)
            .with_context(|| format!("layout {} slide {}", layout.id, page.id))?;
        deck.slides.push(slide);
    }
    deck.extra.insert("private".into(), json!(true));
    deck.extra.insert(
        "harness".into(),
        json!({
            "version":1, "id":doc.id, "view":view.id, "layout":layout.id,
            "study_id":doc.study_id, "study_sha256":doc.study_sha256,
            "content_sha256":digest(content.as_bytes())
        }),
    );
    layout::validate(&deck)?;
    refresh::stamp(&mut deck)?;
    Ok(deck)
}

/// A figure move or crop and its annotations are one undoable editor change.
/// Retarget a manually moved mark in full-image coordinates for later layouts.
pub(super) fn follow_figures(before: &Deck, after: &mut Deck) -> Result<()> {
    if !before.extra.contains_key("harness_base_sha256")
        || before.extra.get("harness").and_then(|v| v.get("version")) != Some(&json!(1))
    {
        return Ok(());
    }
    for slide in &mut after.slides {
        let Some(old) = before.slides.iter().find(|s| s.id == slide.id) else {
            continue;
        };
        let image = |s: &Slide| {
            s.items
                .iter()
                .position(|i| i.id == "figure" && i.kind == "image")
        };
        let (Some(i), Some(j)) = (image(old), image(slide)) else {
            continue;
        };
        let prev = &old.items[i];
        let (first, rest) = slide.items.split_at_mut(j);
        let (current, last) = rest.split_first_mut().context("missing figure")?;
        for mark in first
            .iter_mut()
            .chain(last)
            .filter(|m| m.extra.contains_key("anchor"))
        {
            let Some(prior) = old
                .items
                .iter()
                .find(|m| m.id == mark.id && m.extra.contains_key("anchor"))
            else {
                continue;
            };
            let rect = |m: &Item| [m.x, m.y, m.w, m.h];
            let moved = rect(mark) != rect(prior);
            if !moved
                && rect(prev) == rect(current)
                && prev.crop == current.crop
                && prev.rotate == current.rotate
            {
                continue;
            }
            ensure!(
                current.rotate == 0.,
                "{}: anchored figure rotation requires manual review",
                slide.id
            );
            if moved {
                let [l, t, r, b] = current.crop.unwrap_or_default();
                let sx = (1. - l - r) / current.w;
                let sy = (1. - t - b) / current.h;
                let bounds = [
                    l + (mark.x - current.x) * sx,
                    t + (mark.y - current.y) * sy,
                    mark.w * sx,
                    mark.h * sy,
                ];
                let anchor = mark
                    .extra
                    .get_mut("anchor")
                    .and_then(Value::as_object_mut)
                    .context("invalid anchor")?;
                anchor.insert("bounds".into(), json!(bounds));
            } else {
                ensure!(
                    layout::attached(old, prior)?,
                    "conflict: detached mark {}",
                    mark.id
                );
            }
            [mark.x, mark.y, mark.w, mark.h] = layout::anchored_rect(current, mark)?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests;
