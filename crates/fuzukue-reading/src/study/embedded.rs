//! Private study references on editable slides. Never resolve a path in a deck.
mod author;
pub use author::enrich;

use super::{check_fields, validate, Section, Study, Term};
use crate::deck::{self, Deck, Item, Slide};
use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const STUDY: &str = "evidence_study";
const FIGURES: &str = "evidence_figures";
const SECTIONS: &str = "evidence_sections";
const MAX_STUDY: usize = 1024 * 1024;
const MAX_FIGURES: usize = 20 * 1024 * 1024;

/// Validated, private reading data. Use as plain text in the reader only.
/// Empty optional text and missing images mean unavailable.
pub struct Evidence {
    pub id: String,
    pub title: String,
    pub terms: Vec<Term>,
    sections: Vec<Section>,
    index: HashMap<String, usize>,
    figures: HashMap<String, EvidenceFigure>,
}

/// An authorized, bounded PNG/JPEG data URI with its own attribution.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceFigure {
    pub src: String,
    pub rights: String,
    pub permitted: bool,
}

impl Evidence {
    /// Selected sections in manuscript order, including explicit supplemental reading.
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub fn section(&self, id: &str) -> Option<&Section> {
        self.index.get(id).map(|&i| &self.sections[i])
    }

    pub fn figure(&self, id: &str) -> Option<&EvidenceFigure> {
        self.figures.get(id)
    }

    /// Resolve an item from the same validated deck in author order. Only an
    /// unmapped item falls back to the slide's legacy study.section.
    pub fn for_item(&self, slide: &Slide, item: &Item) -> Vec<&Section> {
        if let Some(ids) = item.extra.get(SECTIONS) {
            return ids
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| self.section(id.as_str()?))
                .collect();
        }
        slide
            .extra
            .get("study")
            .and_then(|s| self.section(s.get("section")?.as_str()?))
            .into_iter()
            .collect()
    }
}

/// Validate the three private evidence fields, including all item bindings.
/// Returns None for a deck without embedded data. Use deck::parse on external
/// JSON first. Re-read after changes, never display unchecked extras directly.
pub fn read_evidence(deck: &Deck) -> Result<Option<Evidence>> {
    let mut evidence = read_bindings(deck)?;
    if let Some(figures) = deck.extra.get(FIGURES) {
        let data = evidence
            .as_mut()
            .context("evidence_figures requires evidence_study")?;
        let mut pixels = 0;
        let mut bytes = 0;
        for (id, value) in figures
            .as_object()
            .context("expected evidence_figures map")?
        {
            let section = data.section(id).context("unknown figure section")?;
            ensure!(value.is_object(), "expected figure object");
            let figure = EvidenceFigure::deserialize(value).context("invalid evidence figure")?;
            authorize(section, figure.permitted, &figure.rights)?;
            bytes += crate::deck_export::validate_figure(&figure.src, &mut pixels)?;
            ensure!(bytes <= MAX_FIGURES, "reference figures exceed 20 MiB");
            data.figures.insert(id.clone(), figure);
        }
    }
    Ok(evidence)
}

pub(crate) fn validate_deck(deck: &Deck, previous: Option<&Deck>) -> Result<()> {
    // The editor alone supplies a validated previous state. A move or paste
    // can change bindings, but identical media and permissions need no decode.
    if previous.is_some_and(|old| {
        old.extra.get(FIGURES) == deck.extra.get(FIGURES)
            && old.extra.get(STUDY) == deck.extra.get(STUDY)
    }) {
        read_bindings(deck)?;
    } else {
        read_evidence(deck)?;
    }
    Ok(())
}

fn read_bindings(deck: &Deck) -> Result<Option<Evidence>> {
    ensure!(
        !deck.extra.contains_key(SECTIONS),
        "evidence_sections belongs on an item"
    );
    let evidence = deck.extra.get(STUDY).map(read_study).transpose()?;
    for slide in &deck.slides {
        ensure!(
            ![STUDY, FIGURES, SECTIONS]
                .iter()
                .any(|key| slide.extra.contains_key(*key)),
            "misplaced slide evidence field"
        );
        for item in &slide.items {
            ensure!(
                !item.extra.contains_key(STUDY) && !item.extra.contains_key(FIGURES),
                "misplaced item evidence field"
            );
            if let Some(value) = item.extra.get(SECTIONS) {
                let data = evidence
                    .as_ref()
                    .context("evidence_sections requires evidence_study")?;
                let ids = value
                    .as_array()
                    .context("expected evidence_sections array")?;
                ensure!(!ids.is_empty(), "empty evidence_sections");
                let mut seen = HashSet::new();
                for id in ids {
                    let id = id.as_str().context("expected section ID string")?;
                    ensure!(seen.insert(id), "duplicate item section");
                    ensure!(data.index.contains_key(id), "unknown item section");
                }
            }
        }
    }
    Ok(evidence)
}

fn read_study(fields: &Value) -> Result<Evidence> {
    ensure!(
        fields.is_object() && fields.get("related").is_none(),
        "expected embedded Study without related paths"
    );
    ensure!(
        serde_json::to_vec(fields)?.len() <= MAX_STUDY,
        "embedded Study exceeds 1 MiB"
    );
    let study = Study::deserialize(fields).context("invalid evidence_study")?;
    validate(&study, fields)?;
    check_text(fields)?;
    deck::id(&study.id)?;
    let mut index = HashMap::new();
    for (i, section) in study.sections.iter().enumerate() {
        let src = &section.source;
        deck::id(&section.id)?;
        ensure!(
            src.pdf.is_empty(),
            "embedded Study cannot contain PDF paths"
        );
        ensure!(
            src.url.is_empty() || deck::valid_link(&src.url),
            "invalid evidence URL"
        );
        ensure!(
            section.permits_excerpts()
                || [
                    &src.original,
                    &src.quote,
                    &section.translation,
                    &section.notes
                ]
                .iter()
                .all(|s| s.is_empty()),
            "embedded excerpts require study permission"
        );
        index.insert(section.id.clone(), i);
    }
    Ok(Evidence {
        id: study.id,
        title: study.title,
        terms: study.terms,
        sections: study.sections,
        index,
        figures: HashMap::new(),
    })
}

fn authorize(section: &Section, permitted: bool, rights: &str) -> Result<()> {
    ensure!(
        section.permits_excerpts() && permitted && !rights.trim().is_empty(),
        "figure requires study permission, permitted=true and rights"
    );
    deck::string(rights, 4096)?;
    let text = Value::String(rights.into());
    check_fields(&text, "", &[])?;
    check_text(&text)
}

// Reject obvious local references in captions, locators and free text as well
// as removing the structured paths. HTTP(S) citations and ratios remain text.
pub(crate) fn check_text(value: &Value) -> Result<()> {
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?i)\bfile:[\\/]|(?:^|[\s"'(（=,、\[{])(?:[a-z]:[\\/]|\\\\|(?:~|\.{1,2})[\\/]"#,
            // Keep division such as "a /b" and "1 /2.5" intact.
            r#"|/\S*[/\\]|/\S+\.[a-z]\w*\b|[^:\s/\\]+[/\\][^:\s]+\.(?:png|jpe?g|pdf|study\.md)\b)"#
        ))
        .unwrap()
    });
    match value {
        Value::String(text) => {
            deck::string(text, deck::MAX_TEXT)?;
            ensure!(
                deck::valid_link(text) || !PATH.is_match(text),
                "local path in embedded reference"
            );
        }
        Value::Array(values) => {
            for v in values {
                check_text(v)?;
            }
        }
        Value::Object(values) => {
            for v in values.values() {
                check_text(v)?;
            }
        }
        _ => (),
    }
    Ok(())
}
