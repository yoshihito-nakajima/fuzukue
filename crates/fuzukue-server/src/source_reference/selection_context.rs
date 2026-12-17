//! The host is on the far side of an authenticated Toryo session. Apply the
//! same binding, format and digest checks to its frozen stream as to a local file.
use super::*;
use crate::store::FrozenSelection;
use anyhow::{ensure, Context as _, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use fuzukue_reading::{deck, study};
use fuzukue_server_protocol::{
    source_reference::{project_scope, PdfRegion, MAX_SOURCE_EXCERPT_BYTES},
    DocumentLocator,
};
use image::{DynamicImage, RgbaImage};
use serde_json::{json, Value};

pub(crate) fn check_binding(
    registered_id: &str,
    file: &DocumentLocator,
    reference: &SourceReference,
) -> Result<usize> {
    let path = Path::new(&file.relative_path);
    ensure!(
        reference.source() == registered_id
            && !file.root_id.is_empty()
            && file.root_id != fuzukue_server_protocol::ENVIRONMENT_DOCUMENT_ROOT
            && reference.scope() == project_scope(file)
            && reference.excerpt().is_none()
    );
    ensure!(matches!(
        reference.locator(),
        SourceLocator::PdfPage { figure: None, .. }
            | SourceLocator::Utf8Span { .. }
            | SourceLocator::Slide { .. }
            | SourceLocator::Section { .. }
            | SourceLocator::Evidence {
                field: None,
                on: Some(_),
                ..
            }
    ));
    // Authorize the coordinate only here. Client-supplied excerpts are never
    // accepted. Projection requires a fresh, independently authorized host read.
    let binding = SourceBinding {
        id: registered_id,
        kind: reference.kind(),
        relative_path: path,
        allow_excerpt: false,
    };
    let limit = binding
        .checked_limit(reference.locator(), false)
        .map_err(|_| anyhow::anyhow!("Unsupported file"))?;
    Ok(if reference.kind() == SourceKind::Slide {
        limit.min(TEXT_BYTES)
    } else {
        limit
    })
}

pub(crate) fn project(reference: SourceReference, bytes: Vec<u8>) -> Result<FrozenSelection> {
    ensure!(&SourceRevision::from_bytes(&bytes) == reference.revision() && reference.excerpt().is_none());
    let (data, jpeg) = match reference.locator() {
        SourceLocator::PdfPage {
            page,
            region,
            figure: None,
        } => {
            let jpeg = page_crop(bytes, page.get() as usize, *region)?;
            (json!({"image":"PDF crop", "page":page}), Some(jpeg))
        }
        SourceLocator::Slide { id, item } => {
            let deck = deck::parse(std::str::from_utf8(&bytes)?)?;
            slide_context(&deck, id, item.as_deref(), None)?
        }
        SourceLocator::Evidence {
            id,
            field: None,
            on: Some(on),
        } => {
            let deck = deck::parse(std::str::from_utf8(&bytes)?)?;
            slide_context(&deck, &on.slide, Some(&on.item), Some(id))?
        }
        SourceLocator::Section { id } => {
            let sections = study::source_sections(std::str::from_utf8(&bytes)?)?;
            let section = sections.iter().find(|s| &s.id == id).context("Missing section")?;
            ensure!(section.permits_excerpts());
            (section_context(section), None)
        }
        span @ SourceLocator::Utf8Span { .. } => {
            let text = std::str::from_utf8(&bytes)?;
            ensure!(!text.contains("```fuzukue-study") && !text.contains('\0'));
            let selected = span.utf8_selection(text).context("Missing span")?;
            ensure!(!selected.trim().is_empty() && selected.len() <= MAX_SOURCE_EXCERPT_BYTES);
            (json!({"text":selected}), None)
        }
        _ => anyhow::bail!("Unsupported selection"),
    };
    ensure!(serde_json::to_vec(&data)?.len() <= 8192);
    Ok(FrozenSelection {
        reference,
        data,
        jpeg,
    })
}

fn bounded(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes.min(text.len()))]
}

fn section_context(s: &study::Section) -> Value {
    if !s.permits_excerpts() {
        return json!({"id":s.id, "restricted":true});
    }
    json!({"id":s.id, "figure":bounded(&s.figure, 384), "page":s.source.page,
           "lecture":bounded(&s.lecture, 640), "quote":bounded(&s.source.quote, 256)})
}

// Item and legacy evidence bindings are resolved on this same parsed revision.
// Never serialize the deck, extras, speaker notes, links or source metadata.
fn slide_context(
    deck: &deck::Deck,
    id: &str,
    selected: Option<&str>,
    specific: Option<&str>,
) -> Result<(Value, Option<Vec<u8>>)> {
    let (index, slide) = deck
        .slides
        .iter()
        .enumerate()
        .find(|(_, s)| s.id == id)
        .context("Missing slide")?;
    let mut data = json!({"page":index+1, "title":bounded(&slide.title, 192)});
    let mut jpeg = None;
    if let Some(id) = selected {
        let item = slide.items.iter().find(|i| i.id == id).context("Missing item")?;
        ensure!(item.kind != "note" && item.extra.get("pdf_background") != Some(&Value::Bool(true)));
        data["item"] = item_context(item, MAX_SOURCE_EXCERPT_BYTES);
        if specific.is_none() && item.kind == "image" && !item.src.is_empty() {
            jpeg = Some(picture(&item.src, item.crop.unwrap_or_default())?);
            data["image"] = json!("selected item");
        }
        if let Some(book) = deck::read_evidence(deck)? {
            let mut sections = book.for_item(slide, item);
            if let Some(id) = specific {
                sections.retain(|s| s.id == id && s.permits_excerpts());
                ensure!(sections.len() == 1);
            }
            let mut evidence = Vec::new();
            for s in sections.iter().take(3) {
                ensure!(valid_source_id(&s.id));
                evidence.push(section_context(s));
                if jpeg.is_none() && s.permits_excerpts() {
                    if let Some(fig) = book.figure(&s.id).filter(|figure| figure.permitted) {
                        jpeg = Some(picture(&fig.src, [0.; 4])?);
                        data["image"] = json!({"evidence":s.id});
                    }
                }
            }
            data["evidence"] = Value::Array(evidence);
            data["more_evidence"] = json!(sections.len() > 3);
        } else {
            ensure!(specific.is_none());
        }
    } else {
        let mut items = slide
            .items
            .iter()
            .filter(|i| i.kind != "note" && i.extra.get("pdf_background") != Some(&Value::Bool(true)));
        let visible = items.by_ref().take(8).map(|i| item_context(i, 320)).collect();
        data["items"] = Value::Array(visible);
        data["more_items"] = json!(items.next().is_some());
    }
    Ok((data, jpeg))
}

fn item_context(i: &deck::Item, max: usize) -> Value {
    let mut item = json!({"id":i.id, "kind":i.kind, "xywh":[i.x,i.y,i.w,i.h], "rotation":i.rotate});
    if matches!(i.kind.as_str(), "text" | "math") {
        item["text"] = json!(bounded(&i.text, max));
        item["truncated"] = json!(i.text.len() > max);
    }
    item
}

fn picture(src: &str, [left, top, right, bottom]: [f64; 4]) -> Result<Vec<u8>> {
    let raw = src
        .strip_prefix("data:image/png;base64,")
        .or_else(|| src.strip_prefix("data:image/jpeg;base64,"))
        .context("Expected embedded image")?;
    let image = image::load_from_memory(&STANDARD.decode(raw)?)?;
    crop(image, [left, top, 1. - right, 1. - bottom])
}

fn page_crop(bytes: Vec<u8>, page: usize, region: Option<PdfRegion>) -> Result<Vec<u8>> {
    let pdf = hayro_syntax::Pdf::new(bytes).map_err(|_| anyhow::anyhow!("Invalid PDF"))?;
    ensure!(crate::pdf_audit::checked_page_count(&pdf).is_some_and(|n| page <= n));
    let page = pdf.pages().get(page - 1).context("Missing page")?;
    let (w, h) = page.render_dimensions();
    ensure!((0.5..=4096.).contains(&w) && (0.5..=4096.).contains(&h));
    let scale = 1600. / w.max(h);
    let pixmap = hayro::render(
        page,
        &hayro::RenderCache::new(),
        &hayro::hayro_interpret::InterpreterSettings {
            render_annotations: false,
            ..Default::default()
        },
        &Default::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    let pixels = RgbaImage::from_raw(
        pixmap.width().into(),
        pixmap.height().into(),
        pixmap.data_as_u8_slice().to_vec(),
    )
    .context("Invalid raster")?;
    let edges = region.map_or([0., 0., 1., 1.], |r| {
        [r.left, r.top, r.right, r.bottom].map(|f| f32::from(f) as f64)
    });
    crop(DynamicImage::ImageRgba8(pixels), edges)
}

fn crop(image: DynamicImage, [l, t, r, b]: [f64; 4]) -> Result<Vec<u8>> {
    let (w, h) = (image.width() as f64, image.height() as f64);
    let (x, y, right, bottom) = (
        (l * w).ceil() as u32,
        (t * h).ceil() as u32,
        (r * w) as u32,
        (b * h) as u32,
    );
    ensure!(x < right && y < bottom && right <= image.width() && bottom <= image.height());
    // Crop before resampling and re-encode without original metadata.
    let mut pixels = image.crop_imm(x, y, right - x, bottom - y).into_rgba8();
    // Discard invisible RGB channels before downsampling or encoding.
    for pixel in pixels.pixels_mut() {
        let a = u32::from(pixel[3]);
        if a != 255 {
            for c in &mut pixel.0[..3] {
                *c = ((u32::from(*c) * a + 255 * (255 - a) + 127) / 255) as u8;
            }
            pixel[3] = 255;
        }
    }
    let mut image = DynamicImage::ImageRgba8(pixels);
    for limit in [1200, 800, 512] {
        if image.width().max(image.height()) > limit {
            image = image.thumbnail(limit, limit);
        }
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 86).encode_image(&image.to_rgb8())?;
        if bytes.len() <= 384 * 1024 {
            return Ok(bytes);
        }
    }
    anyhow::bail!("Image exceeds budget")
}

#[cfg(test)]
mod tests {
    use super::*;
    const DECK: &[u8] = include_bytes!("../../../../tests/fixtures/study-reader/evidence.slides.json");
    const STUDY: &[u8] = include_bytes!("../../../../tests/fixtures/study-reader/garden-pdf.study.md");

    fn target(kind: SourceKind, at: SourceLocator, bytes: &[u8]) -> SourceReference {
        SourceReference::new(
            "desk".into(),
            "garden".into(),
            kind,
            SourceRevision::from_bytes(bytes),
            at,
            None,
        )
        .unwrap()
    }

    #[test]
    fn selected_item_and_only_its_evidence_reach_the_model() {
        let select = |item| {
            target(
                SourceKind::Slide,
                SourceLocator::Slide {
                    id: "observations".into(),
                    item,
                },
                DECK,
            )
        };
        let frozen = project(select(Some("difference".into())), DECK.to_vec()).unwrap();
        assert_eq!(frozen.data["evidence"][0]["id"], "chart");
        assert_eq!(frozen.data["evidence"][1]["id"], "method");
        let data = frozen.data.to_string();
        assert!(
            data.contains("24 cm")
                && !data.contains("PRIVATE")
                && !data.contains("peak")
                && !data.contains(".pdf")
        );
        assert!(frozen.jpeg.is_some());
        let evidence = |id: &str| {
            project(
                target(
                    SourceKind::Slide,
                    SourceLocator::Evidence {
                        id: id.into(),
                        field: None,
                        on: Some(fuzukue_server_protocol::source_reference::SlideItem {
                            slide: "observations".into(),
                            item: "difference".into(),
                        }),
                    },
                    DECK,
                ),
                DECK.to_vec(),
            )
        };
        assert!(evidence("peak").is_err());
        let chart = evidence("chart").unwrap();
        assert_eq!(chart.data["evidence"].as_array().unwrap().len(), 1);
        assert!(chart.jpeg.is_some());
        let other = project(select(Some("limits".into())), DECK.to_vec()).unwrap();
        assert_eq!(other.data["evidence"][0], json!({"id":"peak","restricted":true}));
        assert!(other.jpeg.is_none());
        assert!(project(select(Some("missing".into())), DECK.to_vec()).is_err());
        let page = project(select(None), DECK.to_vec()).unwrap();
        assert_eq!(page.data["page"], 1);
        assert!(!page.data.to_string().contains("PRIVATE"));
    }

    #[test]
    fn selection_context_rejects_other_bindings_paths_and_supplied_excerpts() {
        let mut file = DocumentLocator {
            toryo_id: "desk".into(),
            root_id: "project".into(),
            relative_path: "garden.txt".into(),
        };
        let reference = |text| {
            SourceReference::new(
                project_scope(&file),
                "doc".into(),
                SourceKind::Text,
                SourceRevision::from_bytes(b"mist"),
                SourceLocator::Utf8Span { start: 0, end: 4 },
                text,
            )
            .unwrap()
        };
        let valid = reference(None);
        assert!(check_binding("doc", &file, &valid).is_ok());
        assert!(check_binding("other", &file, &valid).is_err());
        assert!(check_binding("doc", &file, &reference(Some("fake".into()))).is_err());
        for name in [
            "/garden.txt",
            "a/../garden.txt",
            ".private/a.txt",
            "a.study.md",
            "a.slides.json",
            "a.pdf",
        ] {
            file.relative_path = name.into();
            assert!(check_binding("doc", &file, &valid).is_err());
        }
        let bytes = [b'a'; MAX_SOURCE_EXCERPT_BYTES + 1];
        let span = SourceLocator::Utf8Span {
            start: 0,
            end: bytes.len() as u32,
        };
        assert!(project(target(SourceKind::Text, span, &bytes), bytes.to_vec()).is_err());
    }

    #[test]
    fn study_figure_obeys_excerpt_policy() {
        let select = |id: &str| {
            project(
                target(SourceKind::Study, SourceLocator::Section { id: id.into() }, STUDY),
                STUDY.to_vec(),
            )
        };
        assert!(select("dawn").is_err());
        let noon = select("noon").unwrap().data;
        assert_eq!(noon["figure"], "図 2");
        assert_eq!(noon["page"], 2);
        assert!(!noon.to_string().contains("source.pdf"));
    }

    #[test]
    fn stale_bytes_and_invalid_boundary_do_not_select_neighboring_text() {
        let bytes = "a庭z".as_bytes();
        let select = |start| target(SourceKind::Text, SourceLocator::Utf8Span { start, end: 4 }, bytes);
        assert!(project(select(1), "b庭z".as_bytes().to_vec()).is_err());
        assert!(project(select(2), bytes.to_vec()).is_err());
        assert_eq!(
            project(select(1), bytes.to_vec()).unwrap().data,
            json!({"text":"庭"})
        );
    }

    #[test]
    fn pdf_actual_page_and_region_are_rasterized_once() {
        let pages = include_str!("../../../../tests/fixtures/study-reader/pages.slides.json");
        let bytes = fuzukue_reading::deck_export::pdf(pages).unwrap();
        let select = |page: u32, region| {
            target(
                SourceKind::Pdf,
                SourceLocator::PdfPage {
                    page: page.try_into().unwrap(),
                    region,
                    figure: None,
                },
                &bytes,
            )
        };
        let whole = project(select(1, None), bytes.clone()).unwrap().jpeg.unwrap();
        let region = PdfRegion {
            left: 0f32.try_into().unwrap(),
            top: 0f32.try_into().unwrap(),
            right: 0.25f32.try_into().unwrap(),
            bottom: 0.5f32.try_into().unwrap(),
        };
        let crop = project(select(2, Some(region)), bytes.clone())
            .unwrap()
            .jpeg
            .unwrap();
        assert!(
            image::load_from_memory(&crop).unwrap().width()
                < image::load_from_memory(&whole).unwrap().width()
        );
        assert!(project(select(99, None), bytes.clone()).is_err());
    }
}
