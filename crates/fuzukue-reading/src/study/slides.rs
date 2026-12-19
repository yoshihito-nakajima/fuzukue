//! Use the reader's validator and the same excerpt policy as private printing.
mod evidence;
pub use evidence::from_study_evidence;

use super::{parse, permits_excerpts, Section};
use crate::deck::{Deck, Item, Slide, MAX_SLIDES};
use anyhow::{ensure, Result};
use serde_json::json;

fn private_deck(id: &str, title: String) -> Deck {
    let mut deck = Deck::new(title);
    deck.extra.insert("private".into(), json!(true));
    deck.extra.insert("study_id".into(), json!(id));
    deck
}

fn locator(section: &Section) -> String {
    let mut location = section.source.location.clone();
    if let Some(page) = section.source.page {
        location.push_str(&format!(" · p. {page}"));
    }
    location
}

fn study_slide(section: &Section, index: usize) -> Slide {
    let src = &section.source;
    let permitted = permits_excerpts(&src.rights);
    let mut slide = Slide::new(format!("{}:{}", section.id, index + 1), &section.title);
    slide.extra.insert(
        "study".into(),
        json!({
            "section":section.id,"chapter":section.chapter,"page":src.page,
            "pdf":src.pdf,"rights":src.rights,"location":src.location,
            "title":src.title,"url":src.url,"figure":section.figure
        }),
    );
    if index == 0 && permitted {
        slide.notes = section.notes.clone();
        slide.extra.insert(
            "excerpts".into(),
            json!({
                "original":src.original,"quote":src.quote,"translation":section.translation
            }),
        );
    } else if !permitted
        && [
            &section.notes,
            &src.original,
            &src.quote,
            &section.translation,
        ]
        .iter()
        .any(|s| !s.is_empty())
    {
        slide.extra.insert(
            "warning".into(),
            json!("原文・引用・対訳・注記は収録許可の明示がないため除外"),
        );
    }
    slide
}

pub(crate) fn convert(input: &str) -> Result<Deck> {
    let study = parse(input)?;
    let mut deck = private_deck(&study.id, study.title);
    for section in study.sections {
        let src = &section.source;
        let locator = locator(&section);
        let credit = format!("{} · {}", src.title, locator);
        let purpose = format!("{}　{}", section.chapter, section.title);
        ensure!(
            section.id.len() <= 200
                && [
                    credit.len(),
                    purpose.len(),
                    section.figure.len(),
                    src.rights.len(),
                    src.pdf.len(),
                    src.url.len()
                ]
                .into_iter()
                .all(|n| n <= 4096),
            "study heading or source too long for slides"
        );
        for (index, body) in pages(&section.lecture).enumerate() {
            ensure!(
                deck.slides.len() < MAX_SLIDES,
                "study exceeds {MAX_SLIDES} slides"
            );
            let mut slide = study_slide(&section, index);
            let mut add = |id: &str, kind: &str, rect: [f64; 4], text: &str, size: f64| {
                let mut item = Item::new(id, kind, rect);
                item.text = text.into();
                item.font_size = size;
                item.source = credit.clone();
                item.color = "#163147".into();
                item.bold = matches!(id, "purpose" | "figure" | "source");
                if id == "source" {
                    item.link = src.url.clone();
                    item.color = "#075A92".into();
                }
                if matches!(id, "panel" | "figure" | "locator") {
                    item.group = "reference".into();
                }
                if id == "panel" {
                    item.fill = "#E7F3F3".into();
                    item.color = "#528788".into();
                }
                slide.items.push(item);
            };
            add("source", "text", [32., 18., 896., 36.], &src.title, 18.);
            add(
                "purpose",
                "text",
                [32., 60., 896., 68.],
                &format!("目的　{purpose}"),
                24.,
            );
            add("panel", "rect", [32., 140., 364., 324.], "", 20.);
            add(
                "figure",
                "text",
                [52., 164., 324., 144.],
                if section.figure.is_empty() {
                    "参照箇所"
                } else {
                    &section.figure
                },
                22.,
            );
            add("locator", "note", [52., 316., 324., 132.], &locator, 17.);
            add("explanation", "text", [420., 140., 508., 324.], body, 18.);
            add(
                "rights",
                "text",
                [32., 478., 896., 50.],
                &format!("個人用　{}", src.rights),
                13.,
            );
            for item in &mut slide.items {
                item.font_size = size_to_fit(item, &item.text)?;
            }
            deck.slides.push(slide);
        }
    }
    crate::deck::to_json(&deck)?;
    Ok(deck)
}

fn size_to_fit(item: &Item, text: &str) -> Result<f64> {
    // Leave space for line leading and font substitution.
    let mut size = item.font_size;
    loop {
        let columns = (item.w / size * 0.93) as usize;
        let rows: usize = text
            .split('\n')
            .map(|line| line.chars().count().max(1).div_ceil(columns))
            .sum();
        if rows as f64 * size * 1.35 <= item.h {
            return Ok(size);
        }
        ensure!(
            size > 10.,
            "study {} is too long for its slide box; shorten the field",
            item.id
        );
        size -= 1.;
    }
}

// Keep every character, even when splitting a long comparison without spaces.
fn pages(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let (mut rows, mut cols) = (0, 0);
        let mut end = text.len();
        for (pos, c) in text.char_indices() {
            if rows == 11 {
                end = pos;
                break;
            }
            cols += 1;
            if c == '\n' || cols >= 26 {
                rows += 1;
                cols = 0;
            }
        }
        let (page, rest) = text.split_at(end);
        text = rest;
        Some(page)
    })
}
