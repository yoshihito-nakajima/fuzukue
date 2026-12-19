use super::*;
use crate::deck_export;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layout {
    pub version: u8,
    pub id: String,
    background: String,
    slots: BTreeMap<String, Slot>,
    #[serde(default)]
    annotations: BTreeMap<String, Style>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    rect: [f64; 4],
    #[serde(default)]
    style: Style,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Style {
    font_size: Option<f64>,
    color: Option<String>,
    fill: Option<String>,
    align: Option<String>,
    #[serde(default)]
    bold: bool,
}

impl Style {
    fn apply(&self, item: &mut Item) {
        item.font_size = self.font_size.unwrap_or(item.font_size);
        item.bold = self.bold;
        for (value, target) in [
            (&self.color, &mut item.color),
            (&self.fill, &mut item.fill),
            (&self.align, &mut item.align),
        ] {
            if let Some(s) = value {
                target.clone_from(s);
            }
        }
    }
}

impl Figure {
    pub(super) fn validate(&self) -> Result<()> {
        for (panel, &[l, t, r, b]) in &self.panels {
            key(panel)?;
            ensure!(
                [l, t, r, b].iter().all(|v| (0.0..1.).contains(v)) && l + r < 1. && t + b < 1.,
                "invalid panel {panel} crop; use fractions removed on left, top, right, bottom"
            );
        }
        index(&self.marks, |m| &m.id)?;
        for mark in &self.marks {
            let [x, y, w, h] = mark.bounds;
            ensure!(
                x >= 0. && y >= 0. && w > 0. && h > 0. && x + w <= 1. && y + h <= 1.,
                "mark {} needs bounds inside the full figure",
                mark.id
            );
            ensure!(match mark.kind.as_str() {
                "marker" => mark.text.parse::<u32>().is_ok_and(|n| n > 0),
                "note" => !mark.text.trim().is_empty(),
                "rect" | "highlight" | "arrow" => mark.text.is_empty(),
                _ => false,
            }, "invalid mark {}; use numbered marker, note with text or empty rect/highlight/arrow", mark.id);
        }
        Ok(())
    }
}

// Every coordinate comes from the uncropped original. The deck crop stores
// amounts removed, not the bottom-right point. Never clamp an off-panel mark.
fn project(image: &Item, [x, y, w, h]: [f64; 4]) -> Result<[f64; 4]> {
    let [l, t, r, b] = image.crop.unwrap_or_default();
    ensure!(
        x >= l - 1e-9 && y >= t - 1e-9 && x + w <= 1. - r + 1e-9 && y + h <= 1. - b + 1e-9,
        "mark outside crop; choose a wider panel or remove the mark from this visual"
    );
    let sx = image.w / (1. - l - r);
    let sy = image.h / (1. - t - b);
    Ok([
        image.x + (x - l) * sx,
        image.y + (y - t) * sy,
        w * sx,
        h * sy,
    ])
}

fn charge(remaining: &mut usize, bytes: usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(bytes)
        .context("selected items exceed deck budget; split the view")?;
    Ok(())
}

fn bind(
    item: &mut Item,
    refs: &[Reference],
    evidence: &Evidence,
    remaining: &mut usize,
) -> Result<()> {
    if refs.is_empty() {
        return Ok(());
    }
    let mut sections: Vec<&str> = Vec::new();
    let mut locators = Vec::new();
    let mut seen = BTreeSet::new();
    for r in refs {
        ensure!(
            seen.insert((&r.section, &r.figure, &r.panel)),
            "duplicate evidence locator"
        );
        let section = evidence.section(&r.section).context("missing evidence")?;
        let src = &section.source;
        charge(
            remaining,
            src.title.len()
                + src.location.len()
                + r.section.len()
                + r.figure.len()
                + r.panel.len()
                + 128,
        )?;
        if sections.is_empty() {
            item.link.clone_from(&src.url);
        } else {
            item.source.push_str(" / ");
        }
        if !sections.contains(&r.section.as_str()) {
            sections.push(&r.section);
        }
        item.source
            .push_str(&format!("{} · {}", src.title, src.location));
        if let Some(page) = src.page {
            item.source.push_str(&format!(" · p. {page}"));
        }
        if !r.figure.is_empty() {
            item.source.push_str(&format!(" · {}", r.figure));
        }
        if !r.panel.is_empty() {
            item.source.push_str(&format!(" · {}", r.panel));
        }
        locators
            .push(json!({"section":r.section,"page":src.page,"figure":r.figure,"panel":r.panel}));
    }
    item.extra
        .insert("evidence_sections".into(), json!(sections));
    item.extra.insert("locators".into(), json!(locators));
    Ok(())
}

impl Field {
    fn render(&self, item: &mut Item, evidence: &Evidence, remaining: &mut usize) -> Result<()> {
        bind(item, &self.refs, evidence, remaining)?;
        let (state, text) = match self.state {
            State::Unknown => ("未確認", "＿＿＿＿"),
            State::Observed => ("観察", self.value(evidence)?),
            State::Inferred => ("推論", self.value(evidence)?),
        };
        charge(remaining, text.len() + self.label.len())?;
        item.text = format!("{}  [{state}]\n{text}", self.label);
        item.extra.insert(
            "field".into(),
            json!({
                "role":self.role, "label":self.label, "state":self.state, "read":self.read
            }),
        );
        Ok(())
    }

    fn value<'a>(&'a self, evidence: &'a Evidence) -> Result<&'a str> {
        if self.read == Read::Authored {
            return Ok(&self.text);
        }
        // Only access the permission-filtered Study returned by enrich.
        let section = evidence
            .section(&self.refs[0].section)
            .context("missing section")?;
        let value = match self.read {
            Read::Original => &section.source.original,
            Read::Translation => &section.translation,
            Read::Commentary => &section.lecture,
            Read::Authored => unreachable!(),
        };
        ensure!(
            !value.trim().is_empty(),
            "missing or unlicensed {} in section {}; use an unknown field or review the source",
            json!(self.read),
            section.id
        );
        Ok(value)
    }
}

impl Layout {
    // Check template values once before replicating them across the deck.
    pub(super) fn preflight(&self) -> Result<()> {
        super::super::color(&self.background)?;
        for role in self.slots.keys() {
            key(role)?;
            let item = self.item(role, role, "text")?;
            item.validate().with_context(|| format!("slot {role}"))?;
            ensure!(
                item.x >= 0.
                    && item.y >= 0.
                    && item.x + item.w <= crate::deck::WIDTH
                    && item.y + item.h <= crate::deck::HEIGHT,
                "slot {role}: overflow; move inside 960 × 540"
            );
        }
        for (kind, style) in &self.annotations {
            ensure!(
                matches!(
                    kind.as_str(),
                    "marker" | "note" | "rect" | "arrow" | "highlight"
                ),
                "unknown annotation style {kind}"
            );
            let mut item = Item::new(kind, "text", [0., 0., 1., 1.]);
            style.apply(&mut item);
            item.validate()
                .with_context(|| format!("annotation style {kind}"))?;
        }
        Ok(())
    }

    fn item(&self, id: &str, role: &str, kind: &str) -> Result<Item> {
        let slot = self
            .slots
            .get(role)
            .with_context(|| format!("unmapped {id}; add slots.{role}"))?;
        let mut item = Item::new(id, kind, slot.rect);
        slot.style.apply(&mut item);
        Ok(item)
    }

    pub(super) fn place(
        &self,
        page: &Page,
        figures: &Figures,
        evidence: &Evidence,
        remaining: &mut usize,
    ) -> Result<Slide> {
        let mut slide = Slide::new(&page.id, &page.title);
        slide.notes.clone_from(&page.notes);
        slide.background.clone_from(&self.background);
        let mut title = self.item("title", "title", "text")?;
        title.text.clone_from(&page.title);
        slide.items.push(title);
        if let Some(v) = &page.visual {
            self.visual(
                &mut slide,
                v,
                figure(figures, &v.figure, &v.panel)?,
                evidence,
                remaining,
            )?;
        }
        for field in &page.fields {
            ensure!(
                !matches!(field.id.as_str(), "title" | "figure" | "credit"),
                "reserved field ID {}",
                field.id
            );
            let mut item = self.item(&field.id, &field.role, "text")?;
            field
                .render(&mut item, evidence, remaining)
                .with_context(|| format!("field {}", field.id))?;
            slide.items.push(item);
        }
        Ok(slide)
    }

    fn visual(
        &self,
        slide: &mut Slide,
        v: &Visual,
        fig: &Figure,
        evidence: &Evidence,
        remaining: &mut usize,
    ) -> Result<()> {
        let media = evidence
            .figure(&fig.section)
            .context("missing approved image")?;
        let refs = [Reference {
            section: fig.section.clone(),
            figure: fig.id.clone(),
            panel: v.panel.clone(),
        }];
        let mut image = self.item("figure", "figure", "image")?;
        bind(&mut image, &refs, evidence, remaining)?;
        charge(remaining, media.src.len())?;
        let (info, _) = super::super::assets::decode(&media.src)?;
        image.src.clone_from(&media.src);
        // Use the semantic anchor alone. macOS Quick Look drops the fills
        // and outlines of shapes grouped with a picture in PowerPoint.
        image.extra.insert("rights".into(), json!(media.rights));
        image.extra.insert("permitted".into(), json!(true));
        image.extra.insert("sha256".into(), json!(fig.sha256));
        image.crop = fig.panels.get(&v.panel).copied();
        let [l, t, r, b] = image.crop.unwrap_or_default();
        let w = f64::from(info.width) * (1. - l - r);
        let h = f64::from(info.height) * (1. - t - b);
        let scale = (image.w / w).min(image.h / h);
        image.x += (image.w - w * scale) / 2.;
        image.y += (image.h - h * scale) / 2.;
        image.w = w * scale;
        image.h = h * scale;
        let mut credit = self.item("credit", "credit", "text")?;
        bind(&mut credit, &refs, evidence, remaining)?;
        credit.text = format!("{} · {}", credit.source, media.rights);
        let mut marks = Vec::new();
        for id in &v.marks {
            let m = fig
                .marks
                .iter()
                .find(|m| m.id == *id)
                .context("missing annotation")?;
            let rect = project(&image, m.bounds).with_context(|| format!("mark {id}"))?;
            let kind = if m.kind == "marker" { "text" } else { &m.kind };
            let mut item = Item::new(format!("mark:{id}"), kind, rect);
            let style = self
                .annotations
                .get(&m.kind)
                .with_context(|| format!("unmapped mark {id}; add annotations.{}", m.kind))?;
            style.apply(&mut item);
            charge(remaining, m.text.len())?;
            item.text.clone_from(&m.text);
            bind(&mut item, &refs, evidence, remaining)?;
            item.extra.insert(
                "anchor".into(),
                json!({"image":"figure","bounds":m.bounds,"kind":m.kind}),
            );
            marks.push(item);
        }
        slide.items.push(image);
        slide.items.extend(marks);
        slide.items.push(credit);
        Ok(())
    }
}

fn overlaps(a: &Item, b: &Item) -> bool {
    a.x < b.x + b.w - 1e-6
        && b.x < a.x + a.w - 1e-6
        && a.y < b.y + b.h - 1e-6
        && b.y < a.y + a.h - 1e-6
}

pub(super) fn validate(deck: &Deck) -> Result<()> {
    for slide in &deck.slides {
        for (i, item) in slide.items.iter().enumerate() {
            let at = format!("{}/{}", slide.id, item.id);
            item.validate().with_context(|| at.clone())?;
            ensure!(
                item.x >= -1e-6
                    && item.y >= -1e-6
                    && item.x + item.w <= crate::deck::WIDTH + 1e-6
                    && item.y + item.h <= crate::deck::HEIGHT + 1e-6,
                "{at}: overflow; move inside 960 × 540"
            );
            if item.kind != "image" {
                deck_export::check_fit(item).with_context(|| at.clone())?;
            }
            for other in &slide.items[..i] {
                if other.id == "figure" && item.extra.contains_key("anchor") {
                    continue;
                }
                ensure!(
                    !overlaps(item, other),
                    "{at}: collision with {}; separate their slots or annotation bounds",
                    other.id
                );
            }
        }
    }
    deck_export::validate(&crate::deck::to_json(deck)?)
}

pub(super) fn anchored_rect(image: &Item, mark: &Item) -> Result<[f64; 4]> {
    let anchor = &mark.extra["anchor"];
    ensure!(
        anchor["image"] == image.id,
        "invalid image binding on {}",
        mark.id
    );
    let bounds = serde_json::from_value(anchor["bounds"].clone()).context("invalid mark bounds")?;
    project(image, bounds).with_context(|| format!("mark {}", mark.id))
}

pub(super) fn attached(slide: &Slide, mark: &Item) -> Result<bool> {
    let image = slide
        .items
        .iter()
        .find(|i| i.id == "figure")
        .context("missing figure")?;
    Ok(anchored_rect(image, mark)?
        .into_iter()
        .zip([mark.x, mark.y, mark.w, mark.h])
        .all(|(a, b)| (a - b).abs() < 1e-6))
}

pub(super) fn reproject(slide: &mut Slide) -> Result<()> {
    let Some(index) = slide.items.iter().position(|i| i.id == "figure") else {
        return Ok(());
    };
    let (first, rest) = slide.items.split_at_mut(index);
    let (image, last) = rest.split_first_mut().context("missing figure")?;
    for mark in first
        .iter_mut()
        .chain(last)
        .filter(|i| i.extra.contains_key("anchor"))
    {
        [mark.x, mark.y, mark.w, mark.h] = anchored_rect(image, mark)?;
    }
    Ok(())
}
