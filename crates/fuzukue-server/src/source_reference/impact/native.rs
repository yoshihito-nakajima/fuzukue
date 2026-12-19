use std::collections::BTreeMap;
use std::num::NonZeroU32;

use fuzukue_server_protocol::source_reference::{valid_source_id, SourceKind, SourceLocator};
use serde_json::Value;

use super::files::{based_path, Data, File};
use super::{Edge, Gap, Lookup, Point, Reason, Restricted, SourceBinding, Status, MAX_EDGES};

pub(super) fn connections(
    files: &BTreeMap<&str, Lookup<File<'_>>>,
    bindings: &[SourceBinding<'_>],
    edges: &mut Vec<Edge>,
) -> Lookup<Vec<Gap>> {
    let mut gaps = Vec::new();
    let mut studies: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let pdfs: BTreeMap<_, _> = bindings
        .iter()
        .filter(|binding| binding.kind == SourceKind::Pdf)
        .map(|binding| (binding.relative_path, binding.id))
        .collect();
    for (&id, file) in files {
        if let Ok(file) = file {
            match &file.data {
                Data::Study(study, _) => studies.entry(study).or_default().push(id),
                _ => {}
            }
        }
    }

    for (&id, file) in files {
        let Ok(file) = file else { continue };
        match &file.data {
            Data::Study(_, sections) => {
                for section in sections {
                    if let Some(path) = section.source.pdf_path() {
                        let at = section_point(id, &section.id);
                        let page = section.source.page.and_then(NonZeroU32::new);
                        let path = based_path(file.binding.relative_path, path);
                        // Match an exact current binding even when its read failed.
                        // A path in the manuscript cannot add a binding.
                        let pdf = path.as_deref().and_then(|path| pdfs.get(path).copied());
                        if let (Some(pdf), Some(page)) = (pdf, page) {
                            add(
                                edges,
                                at,
                                Point::new(
                                    pdf,
                                    SourceLocator::PdfPage {
                                        page,
                                        region: None,
                                        figure: None,
                                    },
                                ),
                                Reason::StudyPdf,
                            )?;
                        } else {
                            let (status, reason) = if path.is_none() {
                                (Status::Restricted, Reason::Restricted)
                            } else {
                                (Status::Unknown, Reason::UnboundPdf)
                            };
                            gap(&mut gaps, at, status, reason)?;
                        }
                    }
                }
            }
            Data::Deck(deck, evidence) => {
                let legacy = deck.extra.get("study_id").and_then(Value::as_str);
                let study = evidence.as_ref().map(|data| data.id.as_str()).or(legacy);
                let Some(study) = study else { continue };
                let candidates = studies.get(study).map(Vec::as_slice).unwrap_or_default();
                if let Some(evidence) = evidence {
                    for section in evidence.sections() {
                        let at = Point::new(
                            id,
                            SourceLocator::Evidence {
                                id: section.id.clone(),
                                field: None,
                                on: None,
                            },
                        );
                        attach(
                            edges,
                            &mut gaps,
                            at,
                            candidates,
                            &section.id,
                            Reason::EmbeddedStudy,
                        )?;
                    }
                }
                for slide in &deck.slides {
                    let fallback = slide
                        .extra
                        .get("study")
                        .and_then(|value| value.get("section"))
                        .and_then(Value::as_str);
                    for item in &slide.items {
                        let at = Point::new(
                            id,
                            SourceLocator::Slide {
                                id: slide.id.clone(),
                                item: Some(item.id.clone()),
                            },
                        );
                        // This is the same explicit override and legacy fallback as the reader.
                        let ids: Vec<_> = match evidence {
                            Some(data) => data
                                .for_item(slide, item)
                                .into_iter()
                                .map(|section| section.id.as_str())
                                .collect(),
                            None => fallback.into_iter().collect(),
                        };
                        if ids.is_empty() && fallback.is_some() {
                            gap(&mut gaps, at.clone(), Status::Missing, Reason::Missing)?;
                        }
                        if !ids.is_empty() {
                            add(
                                edges,
                                Point::new(
                                    id,
                                    SourceLocator::Slide {
                                        id: slide.id.clone(),
                                        item: None,
                                    },
                                ),
                                at.clone(),
                                Reason::SlideItem,
                            )?;
                        }
                        for section in ids {
                            if !valid_source_id(section) {
                                gap(
                                    &mut gaps,
                                    at.clone(),
                                    Status::Restricted,
                                    Reason::Restricted,
                                )?;
                                continue;
                            }
                            if evidence.is_some() {
                                let target = Point::new(
                                    id,
                                    SourceLocator::Evidence {
                                        id: section.into(),
                                        field: None,
                                        on: None,
                                    },
                                );
                                add(edges, at.clone(), target, Reason::NativeItemEvidence)?;
                            } else {
                                attach(
                                    edges,
                                    &mut gaps,
                                    at.clone(),
                                    candidates,
                                    section,
                                    Reason::LegacyStudy,
                                )?;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(gaps)
}

fn section_point(file: &str, section: &str) -> Point {
    Point::new(file, SourceLocator::Section { id: section.into() })
}

fn attach(
    edges: &mut Vec<Edge>,
    gaps: &mut Vec<Gap>,
    dependent: Point,
    candidates: &[&str],
    section: &str,
    reason: Reason,
) -> Lookup<()> {
    match candidates {
        [file] => add(edges, dependent, section_point(file, section), reason),
        [] => gap(gaps, dependent, Status::Unknown, Reason::UnboundStudy),
        _ => gap(gaps, dependent, Status::Ambiguous, Reason::DuplicateStudy),
    }
}

fn add(edges: &mut Vec<Edge>, dependent: Point, source: Point, reason: Reason) -> Lookup<()> {
    if edges.len() == MAX_EDGES {
        return Err(Restricted);
    }
    edges.push(Edge {
        dependent,
        source,
        reason,
        recorded_revision: None,
    });
    Ok(())
}

fn gap(gaps: &mut Vec<Gap>, point: Point, status: Status, reason: Reason) -> Lookup<()> {
    if gaps.len() == MAX_EDGES {
        return Err(Restricted);
    }
    if point.locator.is_valid() {
        gaps.push(Gap {
            point,
            status,
            reason,
            review: reason.review(),
        });
    }
    Ok(())
}
