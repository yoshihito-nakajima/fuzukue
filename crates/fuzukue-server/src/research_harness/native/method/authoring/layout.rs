use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use super::{revision, scoped, text, write, EDIT_LIMIT};
use crate::research_harness::native::method::{sequence, Yaml};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Section {
    section: usize,
    items: Vec<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedOrder {
    version: u32,
    base: String,
    sections: Vec<Section>,
}

#[derive(Serialize)]
pub(super) struct Layout {
    pub revision: String,
    pub diagnostic: Option<String>,
    pub sections: Vec<Section>,
    pub base_sections: Yaml,
    #[serde(skip)]
    base: String,
    #[serde(skip)]
    path: PathBuf,
}

fn identity(sections: &[Yaml]) -> Vec<Section> {
    sections
        .iter()
        .enumerate()
        .map(|(index, section)| Section {
            section: index + 1,
            items: (1..=sequence(&section["items"]).count()).collect(),
        })
        .collect()
}

fn permutation(values: impl Iterator<Item = usize>, count: usize) -> bool {
    let values = values.collect::<Vec<_>>();
    values.len() == count
        && values
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .eq(1..=count)
}

fn validate(sections: &[Section], base: &[Yaml]) -> Result<()> {
    ensure!(
        permutation(sections.iter().map(|section| section.section), base.len()),
        "METHOD-ORDER: expected a permutation of all sections"
    );
    for section in sections {
        let items = sequence(&base[section.section - 1]["items"]).count();
        ensure!(
            permutation(section.items.iter().copied(), items),
            "METHOD-ORDER: expected a permutation of all items in section {}",
            section.section
        );
    }
    Ok(())
}

pub(super) fn load(root: &Path, name: &str, data: &Yaml) -> Result<Layout> {
    let route = scoped(root, &format!("route/{name}/route.yaml"))?;
    let path = scoped(root, &format!("route/{name}/reading-order.json"))?;
    let original = text(&route, EDIT_LIMIT)?;
    let saved = match path.try_exists()? {
        true => Some(text(&path, EDIT_LIMIT)?),
        false => None,
    };
    let base_sections = data
        .get("sections")
        .cloned()
        .unwrap_or(Yaml::Sequence(Vec::new()));
    let base = revision(&base_sections)?;
    let sections = base_sections
        .as_sequence()
        .context("METHOD-ORDER: sections must be a list")?;
    let order = saved
        .as_ref()
        .map(|saved| -> Result<_> {
            let saved: SavedOrder = serde_json::from_str(saved)?;
            ensure!(saved.version == 1, "unsupported reading order version");
            ensure!(saved.base == base, "declared sections or items changed");
            validate(&saved.sections, sections)?;
            Ok(saved.sections)
        })
        .transpose();
    let (ordered, diagnostic) = match order {
        Ok(Some(order)) => (order, None),
        Ok(None) => (identity(sections), None),
        Err(error) => (identity(sections), Some(format!("METHOD-ORDER {name}: {error:#}. Review the declared order and use reorder to replace the saved order."))),
    };
    Ok(Layout {
        revision: revision(&(original, saved))?,
        diagnostic,
        sections: ordered,
        base_sections,
        base,
        path,
    })
}

impl Layout {
    pub(super) fn apply(&self, route: &mut Yaml) {
        let sections = self
            .base_sections
            .as_sequence()
            .expect("validated sections");
        if let Some(ordered) = route.get_mut("sections") {
            *ordered = Yaml::Sequence(
                self.sections
                    .iter()
                    .map(|position| {
                        let mut section = sections[position.section - 1].clone();
                        if let Some(items) =
                            section.get_mut("items").and_then(Yaml::as_sequence_mut)
                        {
                            let reordered = position
                                .items
                                .iter()
                                .map(|&index| items[index - 1].clone())
                                .collect();
                            *items = reordered;
                        }
                        section
                    })
                    .collect(),
            );
        }
    }

    pub(super) fn save(&self, expected: &str, sections: Vec<Section>) -> Result<bool> {
        super::expect_revision(expected, &self.revision)?;
        validate(
            &sections,
            self.base_sections
                .as_sequence()
                .expect("validated sections"),
        )?;
        let saved = SavedOrder {
            version: 1,
            base: self.base.clone(),
            sections,
        };
        write(&self.path, &serde_json::to_string_pretty(&saved)?)
    }
}
