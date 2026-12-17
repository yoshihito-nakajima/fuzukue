use std::path::Path;

use fuzukue_cards::{book_harness, card_sections, literature};
use fuzukue_reading::{deck, study};
use fuzukue_server_protocol::source_reference::{EvidenceField, SourceKind, SourceLocator};

use super::{Lookup, LookupFailure::Ambiguous, Missing, Restricted};
use crate::research_harness::{method_source_card, writing_source_card};

type Selection = (SourceLocator, Option<String>);

pub(super) fn select(
    kind: SourceKind,
    path: &Path,
    bytes: Vec<u8>,
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    if let SourceLocator::PdfPage { page, .. } = locator {
        let pdf = hayro_syntax::Pdf::new(bytes).map_err(|_| Restricted)?;
        let pages = crate::pdf_audit::checked_page_count(&pdf).ok_or(Restricted)?;
        return if page.get() as usize <= pages {
            Ok((locator.clone(), None))
        } else {
            Err(Missing)
        };
    }

    let text = std::str::from_utf8(&bytes).map_err(|_| Restricted)?;
    match kind {
        SourceKind::Text if text.starts_with("```fuzukue-study") => Err(Restricted),
        SourceKind::Text => selected(
            locator,
            excerpt,
            locator.utf8_selection(text).ok_or(Missing)?,
        ),
        SourceKind::Literature if matches!(locator, SourceLocator::Evidence { .. }) => {
            literature_record(text, locator, excerpt)
        }
        SourceKind::Literature | SourceKind::Method | SourceKind::Writing | SourceKind::Book => {
            card(kind, path, text, locator, excerpt)
        }
        SourceKind::Slide => slides(text, locator, excerpt),
        SourceKind::Study => study(text, locator, excerpt),
        SourceKind::Pdf => Err(Restricted),
    }
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> Lookup<T> {
    let first = matches.next().ok_or(Missing)?;
    if matches.next().is_some() {
        return Err(Ambiguous);
    }
    Ok(first)
}

fn selected(locator: &SourceLocator, excerpt: bool, text: &str) -> Lookup<Selection> {
    let material = if excerpt {
        if text.trim().is_empty() {
            return Err(Missing);
        }
        if text.len() > fuzukue_server_protocol::source_reference::MAX_SOURCE_EXCERPT_BYTES {
            return Err(Restricted);
        }
        Some(text.to_owned())
    } else {
        None
    };
    Ok((locator.clone(), material))
}

fn card(
    kind: SourceKind,
    path: &Path,
    text: &str,
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    let card = parse_card(kind, path, text)?;
    card_section(kind, &card, locator, excerpt)
}

pub(super) struct Card {
    pub id: String,
    aliases: Vec<String>,
    pub body: String,
    question: bool,
}

pub(super) fn parse_card(kind: SourceKind, path: &Path, text: &str) -> Lookup<Card> {
    // Method and Writing normalize line endings in their file readers.
    let normalized;
    let text = if matches!(kind, SourceKind::Method | SourceKind::Writing) && text.contains('\r') {
        normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        &normalized
    } else {
        text
    };
    let (id, aliases, body, question) = match kind {
        SourceKind::Literature => {
            let (id, body) = literature::source_card(path, text).map_err(|_| Restricted)?;
            (id, Vec::new(), body, false)
        }
        SourceKind::Method => {
            let (id, question, body) = method_source_card(text).map_err(|_| Restricted)?;
            (id, Vec::new(), body, question)
        }
        SourceKind::Writing => {
            let (id, label, body) = writing_source_card(path, text).map_err(|_| Restricted)?;
            (id, vec![label], body, false)
        }
        SourceKind::Book => {
            let (id, aliases, body) = book_harness::source_card(text).map_err(|_| Restricted)?;
            (id, aliases, body, false)
        }
        _ => return Err(Restricted),
    };
    Ok(Card {
        id,
        aliases,
        body: body.into(),
        question,
    })
}

pub(super) fn card_section(
    kind: SourceKind,
    card: &Card,
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    let (id, heading) = match locator {
        SourceLocator::Card { id, section } => (id, section.as_deref()),
        SourceLocator::Question { id } if card.question => (id, Some("問い")),
        _ => return Err(Missing),
    };
    if id != &card.id {
        unique(card.aliases.iter().filter(|alias| *alias == id))?;
    }
    let Some(heading) = heading else {
        return Ok((
            SourceLocator::Card {
                id: card.id.clone(),
                section: None,
            },
            None,
        ));
    };
    let (actual, content) = unique(card_sections(&card.body).filter(|(name, _)| {
        *name == heading
            || (kind == SourceKind::Book
                && heading == "Body"
                && matches!(*name, "本文" | "Body (imported text)"))
    }))?;
    let locator = match locator {
        SourceLocator::Question { .. } => SourceLocator::Question {
            id: card.id.clone(),
        },
        _ => SourceLocator::Card {
            id: card.id.clone(),
            section: Some(actual.into()),
        },
    };
    selected(&locator, excerpt, content.trim())
}

fn literature_record(text: &str, locator: &SourceLocator, excerpt: bool) -> Lookup<Selection> {
    let records = literature::source_records(text).map_err(|_| Restricted)?;
    record_selection(&records, locator, excerpt)
}

pub(super) fn record_selection(
    records: &[(String, serde_yaml::Mapping)],
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    let SourceLocator::Evidence { id, field, .. } = locator else {
        return Err(Restricted);
    };
    let key = match field {
        Some(EvidenceField::Text) => Some("text"),
        Some(EvidenceField::Finding) => Some("finding"),
        None if !excerpt => None,
        _ => return Err(Restricted),
    };
    let (_, record) = unique(records.iter().filter(|(record_id, _)| record_id == id))?;
    let content = match key {
        Some(key) => record
            .get(key)
            .and_then(serde_yaml::Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or(Missing)?,
        None => "",
    };
    selected(locator, excerpt, content)
}

fn slides(text: &str, locator: &SourceLocator, excerpt: bool) -> Lookup<Selection> {
    let deck = deck::parse(text).map_err(|_| Restricted)?;
    let evidence = if matches!(locator, SourceLocator::Evidence { .. }) {
        deck::read_evidence(&deck).map_err(|_| Restricted)?
    } else {
        None
    };
    slide_selection(&deck, evidence.as_ref(), locator, excerpt)
}

pub(super) fn slide_selection(
    deck: &deck::Deck,
    evidence: Option<&deck::Evidence>,
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    match locator {
        SourceLocator::Slide { id, item } => {
            let slide = deck
                .slides
                .iter()
                .find(|slide| slide.id == *id)
                .ok_or(Missing)?;
            match item {
                Some(id) => slide_item(slide, id, locator, excerpt),
                None => Ok((locator.clone(), None)),
            }
        }
        SourceLocator::Question { id } => {
            let slide = deck
                .slides
                .iter()
                .find(|slide| slide.id == *id)
                .ok_or(Missing)?;
            slide_item(slide, "question", locator, excerpt)
        }
        SourceLocator::Evidence { id, field, on } => {
            let evidence = evidence.ok_or(Missing)?;
            let section = evidence.section(id).ok_or(Missing)?;
            if let Some(on) = on {
                let slide = deck
                    .slides
                    .iter()
                    .find(|slide| slide.id == on.slide)
                    .ok_or(Missing)?;
                let item = slide
                    .items
                    .iter()
                    .find(|item| item.id == on.item)
                    .ok_or(Missing)?;
                if !evidence
                    .for_item(slide, item)
                    .iter()
                    .any(|section| section.id == *id)
                {
                    return Err(Missing);
                }
            }
            study_evidence(section, *field, locator, excerpt)
        }
        _ => Err(Restricted),
    }
}

fn slide_item(
    slide: &deck::Slide,
    id: &str,
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    let item = slide
        .items
        .iter()
        .find(|item| item.id == id)
        .ok_or(Missing)?;
    if excerpt && !matches!(item.kind.as_str(), "text" | "note" | "math") {
        return Err(Restricted);
    }
    selected(locator, excerpt, &item.text)
}

fn study(text: &str, locator: &SourceLocator, excerpt: bool) -> Lookup<Selection> {
    let sections = study::source_sections(text).map_err(|_| Restricted)?;
    study_selection(&sections, locator, excerpt)
}

pub(super) fn study_selection(
    sections: &[study::Section],
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    match locator {
        SourceLocator::Section { id } => {
            let section = sections
                .iter()
                .find(|section| section.id == *id)
                .ok_or(Missing)?;
            if excerpt && !section.permits_excerpts() {
                return Err(Restricted);
            }
            selected(locator, excerpt, &section.lecture)
        }
        SourceLocator::Evidence { id, field, .. } => {
            let section = sections
                .iter()
                .find(|section| section.id == *id)
                .ok_or(Missing)?;
            study_evidence(section, *field, locator, excerpt)
        }
        _ => Err(Restricted),
    }
}

fn study_evidence(
    section: &study::Section,
    field: Option<EvidenceField>,
    locator: &SourceLocator,
    excerpt: bool,
) -> Lookup<Selection> {
    let content = match field {
        Some(EvidenceField::Original) => &section.source.original,
        Some(EvidenceField::Quote) => &section.source.quote,
        Some(EvidenceField::Translation) => &section.translation,
        None if !excerpt => return Ok((locator.clone(), None)),
        _ => return Err(Restricted),
    };
    if excerpt && !section.permits_excerpts() {
        return Err(Restricted);
    }
    if content.trim().is_empty() {
        return Err(Missing);
    }
    selected(locator, excerpt, content)
}
