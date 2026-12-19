use std::path::Path;

use fuzukue_cards::{card_sections, literature};
use fuzukue_reading::{deck, study};
use fuzukue_server_protocol::source_reference::{SourceKind, SourceLocator, SourceRevision};
use serde::Serialize;

use super::super::{adapters, binding_limit, file_limit, valid_path, Lookup, Missing, Restricted};
use super::{Point, SourceBinding, SourceScope};

pub(super) struct File<'a> {
    pub binding: &'a SourceBinding<'a>,
    pub revision: SourceRevision,
    pub data: Data,
}

pub(super) enum Data {
    Pdf(usize),
    Text(String),
    Card(adapters::Card),
    Records(Vec<(String, serde_yaml::Mapping)>),
    Deck(deck::Deck, Option<deck::Evidence>),
    Study(String, Vec<study::Section>),
}

impl<'a> File<'a> {
    pub fn load(
        scope: &SourceScope,
        binding: &'a SourceBinding<'a>,
        budget: &mut usize,
    ) -> Lookup<Self> {
        let path = binding.relative_path;
        if !valid_path(path) {
            return Err(Restricted);
        }
        let bytes = scope.read_bounded(path, binding_limit(binding.kind, path)?, budget)?;
        let revision = SourceRevision::from_bytes(&bytes);
        let kind = binding.kind;
        let data = if kind == SourceKind::Pdf {
            let pdf = hayro_syntax::Pdf::new(bytes).map_err(|_| Restricted)?;
            Data::Pdf(crate::pdf_audit::checked_page_count(&pdf).ok_or(Restricted)?)
        } else {
            let text = String::from_utf8(bytes).map_err(|_| Restricted)?;
            match kind {
                SourceKind::Pdf => unreachable!(),
                SourceKind::Text if text.starts_with("```fuzukue-study") => return Err(Restricted),
                SourceKind::Text => Data::Text(text),
                SourceKind::Literature if !super::super::has_suffix(path, ".md") => {
                    Data::Records(literature::source_records(&text).map_err(|_| Restricted)?)
                }
                SourceKind::Literature
                | SourceKind::Method
                | SourceKind::Writing
                | SourceKind::Book => Data::Card(adapters::parse_card(kind, path, &text)?),
                SourceKind::Slide => {
                    let (deck, evidence) =
                        deck::parse_with_evidence(&text).map_err(|_| Restricted)?;
                    Data::Deck(deck, evidence)
                }
                SourceKind::Study => {
                    let (id, sections) = study::source_document(&text).map_err(|_| Restricted)?;
                    Data::Study(id, sections)
                }
            }
        };
        Ok(Self {
            binding,
            revision,
            data,
        })
    }

    pub fn resolve(&self, locator: &SourceLocator) -> Lookup<SourceLocator> {
        let kind = self.binding.kind;
        if !kind.accepts(locator) || !locator.is_valid() {
            return Err(Restricted);
        }
        file_limit(kind, self.binding.relative_path, locator)?;
        let (canonical, _) = match &self.data {
            Data::Pdf(pages) => match locator {
                SourceLocator::PdfPage { page, .. } if page.get() as usize <= *pages => {
                    return Ok(locator.clone());
                }
                _ => return Err(Missing),
            },
            Data::Text(text) => {
                locator.utf8_selection(text).ok_or(Missing)?;
                return Ok(locator.clone());
            }
            Data::Card(card) => adapters::card_section(kind, card, locator, false)?,
            Data::Records(records) => adapters::record_selection(records, locator, false)?,
            Data::Deck(deck, evidence) => {
                adapters::slide_selection(deck, evidence.as_ref(), locator, false)?
            }
            Data::Study(_, sections) => adapters::study_selection(sections, locator, false)?,
        };
        Ok(canonical)
    }

    // Version 1 of the impact projection. Emit content-derived selection
    // digests only with the current file grant and, for reading data, rights.
    pub fn selection_revision(&self, locator: &SourceLocator) -> Option<SourceRevision> {
        if !self.binding.allow_excerpt {
            return None;
        }
        use SourceLocator::*;
        match (&self.data, locator) {
            (Data::Text(text), Utf8Span { .. }) => Some(SourceRevision::from_bytes(
                locator.utf8_selection(text)?.as_bytes(),
            )),
            (
                Data::Card(card),
                Card {
                    section: Some(heading),
                    ..
                },
            ) => card_revision(&card.body, heading),
            (Data::Card(card), Question { .. }) => card_revision(&card.body, "問い"),
            (Data::Records(records), Evidence { id, field, .. }) => {
                let (_, record) = records.iter().find(|(key, _)| key == id)?;
                match field {
                    Some(field) => {
                        let key = serde_json::to_value(field).ok()?;
                        digest(record.get(key.as_str()?)?)
                    }
                    None => digest(record),
                }
            }
            (Data::Study(_, sections), Section { id } | Evidence { id, .. }) => {
                study_revision(sections.iter().find(|section| &section.id == id)?)
            }
            (Data::Deck(_, Some(evidence)), Evidence { id, .. }) => {
                study_revision(evidence.section(id)?)
            }
            (
                Data::Deck(deck, _),
                Slide {
                    id,
                    item: Some(item),
                },
            ) => {
                let slide = deck.slides.iter().find(|slide| &slide.id == id)?;
                digest(slide.items.iter().find(|candidate| &candidate.id == item)?)
            }
            (Data::Deck(deck, _), Question { id }) => {
                let slide = deck.slides.iter().find(|slide| &slide.id == id)?;
                digest(slide.items.iter().find(|item| item.id == "question")?)
            }
            _ => None,
        }
    }

    pub fn coordinates(&self, at: &Point) -> (Option<usize>, Option<String>) {
        use SourceLocator::*;
        match (&self.data, &at.locator) {
            (Data::Pdf(_), PdfPage { page, .. }) => (Some(page.get() as usize), None),
            (Data::Study(_, sections), Section { id } | Evidence { id, .. }) => (
                sections
                    .iter()
                    .find(|section| &section.id == id)
                    .and_then(|section| section.source.page)
                    .map(|page| page as usize),
                None,
            ),
            (Data::Deck(_, Some(evidence)), Evidence { id, on: None, .. }) => (
                evidence
                    .section(id)
                    .and_then(|section| section.source.page)
                    .map(|page| page as usize),
                None,
            ),
            (Data::Deck(deck, _), locator) => {
                let id = match locator {
                    Slide { id, .. } | Question { id } => id,
                    Evidence { on: Some(on), .. } => &on.slide,
                    _ => return (None, None),
                };
                deck.slides
                    .iter()
                    .enumerate()
                    .find(|(_, slide)| &slide.id == id)
                    .map(|(index, slide)| {
                        let question = slide
                            .items
                            .iter()
                            .any(|item| item.id == "question")
                            .then(|| slide.id.clone());
                        (Some(index + 1), question)
                    })
                    .unwrap_or_default()
            }
            (_, Question { id }) => (None, Some(id.clone())),
            _ => (None, None),
        }
    }
}

fn card_revision(body: &str, heading: &str) -> Option<SourceRevision> {
    let (_, text) = card_sections(body).find(|(name, _)| *name == heading)?;
    Some(SourceRevision::from_bytes(text.trim().as_bytes()))
}

fn digest(value: &impl Serialize) -> Option<SourceRevision> {
    Some(SourceRevision::from_bytes(&serde_json::to_vec(value).ok()?))
}

fn study_revision(section: &study::Section) -> Option<SourceRevision> {
    section
        .permits_excerpts()
        .then(|| digest(section))
        .flatten()
}

pub(super) fn based_path(base: &Path, relative: &str) -> Option<std::path::PathBuf> {
    if !valid_path(Path::new(relative)) {
        return None;
    }
    Some(base.parent()?.join(relative))
}
