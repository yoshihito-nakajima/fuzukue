use super::{authorize, FIGURES, MAX_FIGURES, MAX_STUDY, SECTIONS, STUDY};
use crate::deck::{self, Deck, MAX_EVIDENCE_SPEC};
use crate::study::{check_fields, parse, Section};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    version: u8,
    items: Vec<Binding>,
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    figures: Vec<Figure>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    slide: String,
    item: String,
    sections: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Figure {
    section: String,
    file: String,
    permitted: bool,
    rights: String,
}

/// Add private references to an existing editable deck. The fenced Study and
/// explicit JSON selection are described in docs/slides-cli.md. Restrict the
/// resolver to a user-approved directory or an in-memory set of allowed images.
/// No filenames from the Study or slides are passed to it.
pub fn enrich(
    mut deck: Deck,
    input: &str,
    map: &str,
    mut resolve: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Deck> {
    ensure!(input.len() <= MAX_STUDY, "study exceeds 1 MiB");
    ensure!(map.len() <= MAX_EVIDENCE_SPEC, "selection exceeds 64 KiB");
    ensure!(
        !deck.extra.contains_key(STUDY),
        "deck already has embedded evidence"
    );
    deck.validate()?;
    let selection: Selection = serde_json::from_str(map).context("invalid evidence map")?;
    check_fields(
        &serde_json::from_str(map)?,
        "",
        &["items", "sections", "include", "figures"],
    )?;
    ensure!(selection.version == 1, "expected evidence map version 1");
    let mut study = parse(input)?;
    let mut selected = HashSet::new();
    for binding in selection.items {
        let slide = deck
            .slides
            .iter_mut()
            .find(|s| s.id == binding.slide)
            .context("unknown slide ID")?;
        let item = slide
            .items
            .iter_mut()
            .find(|i| i.id == binding.item)
            .context("unknown item ID")?;
        ensure!(
            !item.extra.contains_key(SECTIONS),
            "duplicate slide/item binding"
        );
        selected.extend(binding.sections.iter().cloned());
        item.extra.insert(SECTIONS.into(), json!(binding.sections));
    }
    for id in selection.include {
        ensure!(selected.insert(id), "duplicate supplemental section");
    }
    ensure!(!selected.is_empty(), "select at least one study section");
    study.sections.retain(|s| selected.contains(&s.id));
    ensure!(
        selected.len() == study.sections.len(),
        "unknown study section ID"
    );

    let sections = study
        .sections
        .iter()
        .map(project)
        .collect::<Result<Vec<_>>>()?;
    deck.extra.insert(
        STUDY.into(),
        json!({
            "version": study.version, "id": study.id, "title": study.title,
            "terms": study.terms, "sections": sections
        }),
    );
    // Validate every binding, name and permission before the first file read.
    let data = super::read_evidence(&deck)?.context("missing embedded Study")?;
    let mut seen = HashSet::new();
    for image in &selection.figures {
        ensure!(seen.insert(&image.section), "duplicate section figure");
        let section = data
            .section(&image.section)
            .context("figure requires a selected section")?;
        authorize(section, image.permitted, &image.rights)?;
        deck::check_figure_name(&image.file)?;
    }
    let mut figures = Map::new();
    let mut total = 0;
    for image in selection.figures {
        let (src, _, _) = deck::local_figure(&image.file, |name| {
            let bytes = resolve(name)?;
            total += bytes.len();
            ensure!(total <= MAX_FIGURES, "reference figures exceed 20 MiB");
            Ok(bytes)
        })?;
        figures.insert(
            image.section,
            json!({"src":src, "rights":image.rights, "permitted":true}),
        );
    }
    if !figures.is_empty() {
        deck.extra.insert(FIGURES.into(), Value::Object(figures));
    }
    deck::to_json(&deck)?;
    Ok(deck)
}

// Keep the standard Study shape, without any local PDF or disallowed passages.
fn project(section: &Section) -> Result<Value> {
    let mut value = serde_json::to_value(section)?;
    let source = value["source"]
        .as_object_mut()
        .context("invalid study source")?;
    source.remove("pdf");
    if !section.permits_excerpts() {
        source.remove("original");
        source.remove("quote");
        let fields = value.as_object_mut().context("invalid study section")?;
        fields.remove("translation");
        fields.remove("notes");
    }
    Ok(value)
}
