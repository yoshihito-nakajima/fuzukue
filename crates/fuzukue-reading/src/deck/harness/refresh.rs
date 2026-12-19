//! Three-way update. A pristine generated deck is the base, never the user's
//! working copy. Unsupported edits are conflicts even when a slide disappears.
use super::*;
use anyhow::bail;

const BASE: &str = "harness_base_sha256";

pub(super) fn stamp(deck: &mut Deck) -> Result<()> {
    let hash = digest(&serde_json::to_vec(deck)?);
    deck.extra.insert(BASE.into(), json!(hash));
    super::super::to_json(deck)?;
    Ok(())
}

fn pristine(deck: &Deck) -> Result<()> {
    let mut copy = deck.clone();
    let hash = copy
        .extra
        .remove(BASE)
        .context("missing harness baseline")?;
    ensure!(
        hash == digest(&serde_json::to_vec(&copy)?),
        "conflict: expected the unedited generated baseline; keep edits in --edited"
    );
    Ok(())
}

/// Keep the *new* pristine generation's fingerprint in the merged deck.
/// Retain the new baseline separately for the next three-way update.
pub fn refresh(mut next: Deck, base: &Deck, edited: &Deck) -> Result<Deck> {
    pristine(&next)?;
    pristine(base)?;
    edited.validate()?;
    let old = base
        .extra
        .get("harness")
        .context("missing baseline provenance")?;
    let new = next
        .extra
        .get("harness")
        .context("missing new provenance")?;
    for key in ["version", "id", "study_id", "view"] {
        ensure!(old[key] == new[key], "conflict: changed harness {key}");
    }
    ensure!(
        base.extra == edited.extra,
        "conflict: evidence, baseline or deck metadata edited; update the inputs"
    );
    let changed_figures: BTreeSet<_> = base
        .extra
        .get("evidence_figures")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|figures| figures.iter())
        .filter(|(id, media)| {
            next.extra.get("evidence_figures").and_then(|v| v.get(*id)) != Some(*media)
        })
        .map(|(id, _)| id.as_str())
        .collect();
    ensure!(
        base.slides
            .iter()
            .map(|s| &s.id)
            .eq(edited.slides.iter().map(|s| &s.id)),
        "conflict: slides added, removed, renamed or reordered; update content and view"
    );
    merge("deck title", &base.title, &edited.title, &mut next.title)?;
    for (a, b) in base.slides.iter().zip(&edited.slides) {
        if a == b {
            continue;
        }
        let id = &a.id;
        let c = next
            .slides
            .iter_mut()
            .find(|s| s.id == *id)
            .with_context(|| format!("conflict: edited slide {id} removed from view"))?;
        ensure!(
            a.extra == b.extra
                && a.items
                    .iter()
                    .map(|i| &i.id)
                    .eq(b.items.iter().map(|i| &i.id)),
            "conflict: slide {id} metadata, IDs, items or z-order edited; reconcile in the source"
        );
        merge("title", &a.title, &b.title, &mut c.title).context(id.clone())?;
        merge("notes", &a.notes, &b.notes, &mut c.notes).context(id.clone())?;
        merge(
            "background",
            &a.background,
            &b.background,
            &mut c.background,
        )
        .context(id.clone())?;
        for (before, edit) in a.items.iter().zip(&b.items) {
            if before == edit {
                continue;
            }
            let at = format!("{id}/{}", before.id);
            if let Some(refs) = before.extra.get("locators").and_then(Value::as_array) {
                ensure!(!refs.iter().any(|r| r["figure"] != "" &&
                    r["section"].as_str().is_some_and(|id| changed_figures.contains(id))),
                    "{at}: conflict: linked figure or permission changed; review the edit against the new image");
            }
            let target = c
                .items
                .iter_mut()
                .find(|i| i.id == edit.id)
                .with_context(|| format!("conflict: edited {at} removed"))?;
            merge_item(
                before,
                edit,
                target,
                b,
                old["study_sha256"] != new["study_sha256"],
            )
            .with_context(|| at)?;
        }
        layout::reproject(c)?;
    }
    layout::validate(&next).context("conflict after applying overrides")?;
    Ok(next)
}

fn merge<T: Clone + PartialEq + Serialize>(name: &str, a: &T, b: &T, c: &mut T) -> Result<()> {
    if a != b {
        ensure!(
            a == c || b == c,
            "conflict: {name} changed in both source and edited copy"
        );
        embedded::check_text(&serde_json::to_value(b)?)?;
        c.clone_from(b);
    }
    Ok(())
}

fn merge_item(a: &Item, b: &Item, c: &mut Item, edited: &Slide, study_changed: bool) -> Result<()> {
    // Enumerate supported properties. Comparing the rest catches metadata,
    // media, links, rotation and future fields without a lossy default.
    let mut rest = b.clone();
    macro_rules! property {
        ($field:ident) => {{
            merge(stringify!($field), &a.$field, &b.$field, &mut c.$field)?;
            rest.$field.clone_from(&a.$field);
        }};
    }
    ensure!(
        a.kind == c.kind
            && a.extra.get("field") == c.extra.get("field")
            && a.extra.get("locators") == c.extra.get("locators"),
        "conflict: field meaning, panel or reference changed"
    );
    if a.text != b.text {
        ensure!(
            a.id != "credit"
                && a.kind != "image"
                && a.extra.get("field").is_none_or(|f| f["read"] == "authored"),
            "conflict: edit excerpts or attribution in the source"
        );
        ensure!(
            !study_changed || !a.extra.contains_key("evidence_sections"),
            "conflict: recheck edited text against changed Study"
        );
    }
    property!(text);
    property!(color);
    property!(fill);
    property!(bold);
    property!(font_size);
    property!(align);
    property!(crop);
    if a.extra.contains_key("anchor") {
        let anchor = c
            .extra
            .get_mut("anchor")
            .context("conflict: annotation removed")?;
        let adjusted = rest
            .extra
            .get_mut("anchor")
            .context("conflict: annotation detached")?;
        ensure!(
            adjusted.is_object()
                && anchor.is_object()
                && adjusted["kind"] == anchor["kind"]
                && adjusted["image"] == anchor["image"],
            "conflict: annotation type or target changed"
        );
        merge(
            "annotation bounds",
            &a.extra["anchor"]["bounds"],
            &adjusted["bounds"],
            &mut anchor["bounds"],
        )?;
        adjusted["bounds"] = a.extra["anchor"]["bounds"].clone();
        ensure!(
            layout::attached(edited, b)?,
            "conflict: moved annotation; update its original figure bounds"
        );
        // This geometry is derived from the edited figure, not an override.
        (rest.x, rest.y, rest.w, rest.h) = (a.x, a.y, a.w, a.h);
    } else {
        property!(x);
        property!(y);
        property!(w);
        property!(h);
    }
    if &rest != a {
        bail!("conflict: changed media, attribution, metadata, group or rotation; reconcile in source");
    }
    Ok(())
}
