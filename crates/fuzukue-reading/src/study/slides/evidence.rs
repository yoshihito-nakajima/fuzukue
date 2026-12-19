//! Explicit inputs only. Never infer a purpose, a claim, or an image from prose.
use super::{locator, private_deck, size_to_fit, study_slide};
use crate::deck::{local_figure, Deck, Item, Slide, MAX_EVIDENCE_SPEC};
use crate::study::{check_fields, parse, permits_excerpts, present, required, Section};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    version: u8,
    section: String,
    purpose: String,
    #[serde(default)]
    context: Vec<Link>,
    #[serde(default)]
    annotation: String,
    #[serde(default)]
    observation: String,
    #[serde(default)]
    hypothesis: String,
    #[serde(default, deserialize_with = "present")]
    explanation: Option<String>,
    #[serde(default, deserialize_with = "present")]
    image: Option<Figure>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    label: String,
    url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Figure {
    file: String,
    permitted: bool,
    rights: String,
}

/// Select one validated study v1 section using a v1 evidence spec (see slides-cli.md).
/// The resolver is called only for an approved relative PNG/JPEG name. Restrict
/// it to a user-approved directory or an in-memory set of permitted images.
pub fn from_study_evidence(
    input: &str,
    spec: &str,
    resolve: impl FnOnce(&str) -> Result<Vec<u8>>,
) -> Result<Deck> {
    ensure!(input.len() <= 1024 * 1024, "study exceeds 1 MiB");
    ensure!(
        spec.len() <= MAX_EVIDENCE_SPEC,
        "evidence spec exceeds 64 KiB"
    );
    let layout: Spec = serde_json::from_str(spec).context("invalid evidence spec")?;
    check_fields(&serde_json::from_str(spec)?, "", &["context"])?;
    ensure!(layout.version == 1, "expected evidence spec version 1");
    required(&[&layout.section, &layout.purpose]).context("expected section ID and purpose")?;
    ensure!(
        layout.context.len() <= 2,
        "expected at most two context links"
    );
    for link in &layout.context {
        required(&[&link.label, &link.url]).context("expected context label and URL")?;
    }

    let study = parse(input)?;
    let section = study
        .sections
        .iter()
        .find(|s| s.id == layout.section)
        .context("unknown study section ID")?;
    if let Some(image) = &layout.image {
        ensure!(
            permits_excerpts(&section.source.rights)
                && image.permitted
                && !image.rights.trim().is_empty(),
            "figure requires study permission, image.permitted=true and image.rights"
        );
    }
    let mut deck = private_deck(&study.id, study.title);
    let mut slide = study_slide(section, 0);
    slide.extra.insert(
        "layout".into(),
        json!({
            "name": "evidence", "version": 1,
            "explanation": if layout.explanation.is_some() { "spec" } else { "lecture" }
        }),
    );
    arrange(&mut slide, section, &layout)?;
    deck.slides.push(slide);
    deck.validate()?;

    // Check selection, rights, links and text fit before requesting any bytes.
    if let Some(image) = &layout.image {
        let (src, w, h) = local_figure(&image.file, resolve)?;
        let scale = (392. / f64::from(w)).min(178. / f64::from(h));
        let (w, h) = (f64::from(w) * scale, f64::from(h) * scale);
        let mut figure = Item::new("figure", "image", [244. - w / 2., 247. - h / 2., w, h]);
        figure.src = src;
        figure.source = format!("{} · {}", section.source.title, locator(section));
        figure.text.clone_from(&section.figure);
        figure.group = "reference".into();
        figure
            .extra
            .insert("permitted".into(), json!(image.permitted));
        figure.extra.insert("rights".into(), json!(image.rights));
        deck.slides[0].items.push(figure);
    }
    Ok(deck)
}

fn prompt(value: &str) -> &str {
    if value.is_empty() {
        "＿＿＿＿＿＿"
    } else {
        value
    }
}

fn arrange(slide: &mut Slide, section: &Section, spec: &Spec) -> Result<()> {
    let src = &section.source;
    let location = locator(section);
    let credit = format!("{} · {location}", src.title);
    let add = |id: &str, rect, value: &str, size, bold| {
        let mut item = Item::new(id, "text", rect);
        item.text = value.into();
        item.font_size = size;
        item.color = "#163147".into();
        item.bold = bold;
        item.source.clone_from(&credit);
        item
    };

    let items = &mut slide.items;
    items.push(add(
        "title",
        [32., 12., 896., 42.],
        &section.title,
        28.,
        true,
    ));
    let source_width = 896. - 208. * spec.context.len() as f64;
    let mut source = add(
        "source",
        [32., 56., source_width, 36.],
        &src.title,
        17.,
        true,
    );
    source.link.clone_from(&src.url);
    source.color = "#075A92".into();
    items.push(source);
    for (i, link) in spec.context.iter().enumerate() {
        let x = 48. + source_width + i as f64 * 208.;
        let mut item = add(
            &format!("context-{}", i + 1),
            [x, 56., 192., 36.],
            &link.label,
            15.,
            true,
        );
        item.link.clone_from(&link.url);
        item.source.clone_from(&link.label);
        item.color = "#075A92".into();
        items.push(item);
    }
    items.push(add(
        "purpose",
        [32., 94., 896., 46.],
        &format!("目的　{}", spec.purpose),
        20.,
        true,
    ));

    let explanation = spec.explanation.as_deref().unwrap_or(&section.lecture);
    for (id, label, value, y, height, color) in [
        ("explanation", "説明", explanation, 148., 122., "#163147"),
        (
            "observation",
            "観察",
            spec.observation.as_str(),
            306.,
            54.,
            "#136C68",
        ),
        (
            "hypothesis",
            "仮説",
            spec.hypothesis.as_str(),
            394.,
            54.,
            "#8A4C15",
        ),
    ] {
        let mut heading = add(
            &format!("{id}-label"),
            [484., y, 444., 24.],
            label,
            17.,
            true,
        );
        heading.color = color.into();
        items.push(heading);
        items.push(add(
            id,
            [484., y + 28., 444., height],
            prompt(value),
            18.,
            false,
        ));
    }

    let mut rights = format!("個人用　{}", src.rights);
    if let Some(image) = &spec.image {
        rights.push_str(&format!("　図版　{}", image.rights));
    }
    items.push(add("rights", [32., 486., 896., 44.], &rights, 13., false));

    let mut panel = Item::new("panel", "rect", [32., 148., 424., 328.]);
    panel.fill = "#E7F3F3".into();
    panel.group = "reference".into();
    items.push(panel);
    let (citation, annotation) = if spec.image.is_some() {
        ([48., 342., 392., 60.], [48., 408., 392., 58.])
    } else {
        let mut label = add(
            "figure",
            [48., 172., 392., 40.],
            "参照箇所（図版未添付）",
            20.,
            true,
        );
        label.group = "reference".into();
        items.push(label);
        ([48., 222., 392., 116.], [48., 350., 392., 110.])
    };
    let cite = if section.figure.is_empty() {
        location
    } else {
        format!("{} · {location}", section.figure)
    };
    let mut position = add("locator", citation, &cite, 17., true);
    position.group = "reference".into();
    items.push(position);
    let mut note = add(
        "annotation",
        annotation,
        &format!("図注　{}", prompt(&spec.annotation)),
        15.,
        false,
    );
    note.group = "reference".into();
    items.push(note);

    for item in items {
        let text = crate::deck_export::normalize_text(&item.text);
        item.font_size = size_to_fit(item, &text)?;
    }
    Ok(())
}
