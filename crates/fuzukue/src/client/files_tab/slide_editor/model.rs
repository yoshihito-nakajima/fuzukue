use super::{evidence::Book, new_id};
use anyhow::{ensure, Result};
use fuzukue_reading::deck::{Alignment, Deck, Editor, Item, Slide, HEIGHT, WIDTH};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Field {
    Text,
    Link,
    Source,
    Notes,
    Title,
    Name,
}
impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Link => "link",
            Self::Source => "source",
            Self::Notes => "notes",
            Self::Title => "title",
            Self::Name => "name",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Go(usize),
    Add,
    Duplicate,
    Remove,
    Shift(isize),
    Insert(&'static str),
    Delete,
    CopyObjects,
    DuplicateObjects,
    SelectAll,
    Nudge(f64, f64),
    Group(bool),
    Align(Alignment),
    Front,
    Ink(&'static str),
    Fill(&'static str),
    Bold,
    RotateArrow,
    Size(f64),
    Justify(&'static str),
    Crop(Option<usize>),
    Undo,
    Redo,
}

pub(super) struct Model {
    pub editor: Editor,
    pub book: Option<Book>,
    pub page: usize,
    pub selected: Vec<usize>,
    pub dirty: bool,
    clipboard: Option<ObjectClipboard>,
}

struct ObjectClipboard {
    page_id: String,
    items: Vec<Item>,
}

pub(super) fn background(item: &Item) -> bool {
    item.kind == "image" && item.extra.get("pdf_background").and_then(|v| v.as_bool()) == Some(true)
}

fn keep_in_reach<'a>(items: impl Iterator<Item = &'a Item>, dx: f64, dy: f64) -> (f64, f64) {
    items.fold((dx, dy), |(dx, dy), i| {
        // Leave a visible grip where possible and accept objects already off the page.
        let clamp = |delta: f64, position: f64, size: f64, extent: f64| {
            delta.clamp(
                (1. - position - size).min(0.).max(-4096. - position),
                (extent - position - 1.).max(0.).min(4096. - position),
            )
        };
        (clamp(dx, i.x, i.w, WIDTH), clamp(dy, i.y, i.h, HEIGHT))
    })
}

fn fresh_copies(mut items: Vec<Item>, offset: bool) -> Vec<Item> {
    let (dx, dy) = if offset {
        const STEP: f64 = 16.;
        let x = if items.iter().any(|i| i.x + i.w + STEP > WIDTH) {
            -STEP
        } else {
            STEP
        };
        let y = if items.iter().any(|i| i.y + i.h + STEP > HEIGHT) {
            -STEP
        } else {
            STEP
        };
        keep_in_reach(items.iter(), x, y)
    } else {
        (0., 0.)
    };
    let mut groups = HashMap::new();
    for i in &mut items {
        i.id = new_id();
        i.x += dx;
        i.y += dy;
        if !i.group.is_empty() {
            i.group = groups.entry(i.group.clone()).or_insert_with(new_id).clone();
        }
    }
    items
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Motion {
    pub resize: bool,
    pub dx: f64,
    pub dy: f64,
}
impl Motion {
    pub fn geometry(self, item: &Item) -> [f64; 4] {
        let (x, y, w, h) = (item.x, item.y, item.w, item.h);
        if self.resize {
            [
                x,
                y,
                (w + self.dx).clamp(1., 4096.),
                (h + self.dy).clamp(1., 4096.),
            ]
        } else {
            [x + self.dx, y + self.dy, w, h]
        }
    }
}

impl Model {
    pub fn new(deck: Deck, dirty: bool) -> Result<Self> {
        ensure!(!deck.slides.is_empty(), "No slides");
        Ok(Self {
            book: Book::load(&deck)?,
            editor: Editor::new(deck)?,
            page: 0,
            selected: vec![],
            dirty,
            clipboard: None,
        })
    }
    pub fn deck(&self) -> &Deck {
        self.editor.deck()
    }
    // The editor validates bindings on every transaction. Desktop commands
    // never replace the embedded study or figures, only the items referencing
    // them. Reindex after structural changes, outside render and text input.
    pub fn rebind(&mut self) {
        if let Some(book) = &mut self.book {
            book.bind(self.editor.deck());
        }
    }
    pub fn slide(&self) -> &Slide {
        &self.deck().slides[self.page]
    }
    pub fn first(&self) -> Option<&Item> {
        self.selected.first().map(|i| &self.slide().items[*i])
    }
    pub fn can_paste(&self) -> bool {
        self.clipboard.is_some()
    }
    pub fn has_editable_items(&self) -> bool {
        self.slide().items.iter().any(|i| !background(i))
    }
    pub fn can_group(&self, group: bool) -> bool {
        if group {
            self.selected.len() > 1
                && self.first().is_some_and(|first| {
                    first.group.is_empty()
                        || self
                            .selected
                            .iter()
                            .any(|&i| self.slide().items[i].group != first.group)
                })
        } else {
            self.selected
                .iter()
                .any(|&i| !self.slide().items[i].group.is_empty())
        }
    }
    pub fn select(&mut self, index: usize, shift: bool) {
        let item = &self.slide().items[index];
        if background(item) {
            self.selected.clear();
            return;
        }
        let group: Vec<_> = self
            .slide()
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, x)| {
                (!background(x)
                    && (i == index || (!item.group.is_empty() && x.group == item.group)))
                    .then_some(i)
            })
            .collect();
        if shift && self.selected.contains(&index) {
            self.selected.retain(|i| !group.contains(i));
        } else {
            if !shift && !self.selected.contains(&index) {
                self.selected.clear()
            }
            for i in group {
                if !self.selected.contains(&i) {
                    self.selected.push(i)
                }
            }
        }
    }
    pub fn value(&self, field: Field) -> &str {
        match field {
            Field::Name => &self.deck().title,
            Field::Title => &self.slide().title,
            Field::Notes => &self.slide().notes,
            Field::Text => &self.first().unwrap().text,
            Field::Source => &self.first().unwrap().source,
            Field::Link => &self.first().unwrap().link,
        }
    }
    pub fn edit(&mut self, field: Field, value: String) -> Result<()> {
        if self.value(field) == value {
            return Ok(());
        }
        let page = self.page;
        let selected = &self.selected;
        self.editor.change(|d| {
            let s = &mut d.slides[page];
            match field {
                Field::Name => d.title = value,
                Field::Title => s.title = value,
                Field::Notes => s.notes = value,
                Field::Text => s.items[selected[0]].text = value,
                Field::Source => s.items[selected[0]].source = value,
                Field::Link => s.items[selected[0]].link = value,
            }
            Ok(())
        })?;
        if field == Field::Text {
            self.rebind();
        }
        self.dirty = true;
        Ok(())
    }
    pub fn insert(&mut self, item: Item) -> Result<()> {
        let id = self.slide().id.clone();
        self.editor.add_item(&id, item)?;
        self.rebind();
        self.selected = vec![self.slide().items.len() - 1];
        self.dirty = true;
        Ok(())
    }
    fn selected_items(&self) -> Vec<Item> {
        // The slide array determines stacking order, regardless of click order.
        self.slide()
            .items
            .iter()
            .enumerate()
            .filter(|(n, i)| self.selected.contains(n) && !background(i))
            .map(|(_, i)| i.clone())
            .collect()
    }
    fn insert_copies(
        &mut self,
        items: Vec<Item>,
        check: impl FnOnce(&Deck) -> Result<()>,
    ) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let page = self.page;
        let start = self.slide().items.len();
        let end = start + items.len();
        self.editor.change(|deck| {
            deck.slides[page].items.extend(items);
            check(deck)
        })?;
        self.selected = (start..end).collect();
        self.rebind();
        self.dirty = true;
        Ok(())
    }
    pub fn paste(&mut self, check: impl FnOnce(&Deck) -> Result<()>) -> Result<()> {
        let Some(clipboard) = &self.clipboard else {
            return Ok(());
        };
        let items = fresh_copies(
            clipboard.items.clone(),
            clipboard.page_id == self.slide().id,
        );
        self.insert_copies(items, check)
    }
    fn modify(&mut self, change: impl Fn(&mut Item)) -> Result<()> {
        let selected = &self.selected;
        let page = self.page;
        ensure!(!selected.is_empty(), "Select an object");
        self.editor.change(|d| {
            for &i in selected {
                change(&mut d.slides[page].items[i])
            }
            Ok(())
        })?;
        self.dirty = true;
        Ok(())
    }
    pub fn motion(&mut self, mut motion: Motion) -> Result<()> {
        if !motion.resize {
            let items = self.selected.iter().map(|&i| &self.slide().items[i]);
            (motion.dx, motion.dy) = keep_in_reach(items, motion.dx, motion.dy);
        }
        if self.selected.is_empty() || (motion.dx == 0. && motion.dy == 0.) {
            return Ok(());
        }
        self.modify(|i| [i.x, i.y, i.w, i.h] = motion.geometry(i))
    }
    pub fn apply(&mut self, action: Action) -> Result<()> {
        use Action::*;
        let page = self.page;
        let id = self.slide().id.clone();
        let count = self.deck().slides.len();
        match action {
            CopyObjects => {
                let items = self.selected_items();
                if !items.is_empty() {
                    self.clipboard = Some(ObjectClipboard { page_id: id, items });
                }
                return Ok(());
            }
            DuplicateObjects => {
                let items = fresh_copies(self.selected_items(), true);
                return self.insert_copies(items, |_| Ok(()));
            }
            SelectAll => {
                self.selected = self
                    .slide()
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(n, i)| (!background(i)).then_some(n))
                    .collect();
                return Ok(());
            }
            Nudge(dx, dy) => {
                return self.motion(Motion {
                    resize: false,
                    dx,
                    dy,
                })
            }
            Go(to) => {
                ensure!(to < count, "Missing page");
                self.page = to;
                self.selected.clear();
                return Ok(());
            }
            Add | Duplicate => {
                let mut slide = if matches!(action, Duplicate) {
                    self.slide().clone()
                } else {
                    Slide::new("", "")
                };
                slide.id = new_id();
                self.editor.change(|d| {
                    d.slides.insert(page + 1, slide);
                    Ok(())
                })?;
                self.page += 1;
                self.selected.clear();
            }
            Remove => {
                ensure!(count > 1, "Keep at least one slide");
                self.editor.remove_slide(&id)?;
                self.page = page.min(count - 2);
                self.selected.clear();
            }
            Shift(by) => {
                let to = page.saturating_add_signed(by).min(count - 1);
                if to == page {
                    return Ok(());
                }
                self.editor.reorder_slide(&id, to)?;
                self.page = to;
            }
            Undo | Redo => {
                let changed = if matches!(action, Undo) {
                    self.editor.undo()?
                } else {
                    self.editor.redo()?
                };
                if !changed {
                    return Ok(());
                }
                self.page = self
                    .deck()
                    .slides
                    .iter()
                    .position(|s| s.id == id)
                    .unwrap_or(page.min(self.deck().slides.len() - 1));
                self.selected.clear();
            }
            Insert(kind) => {
                let d = 24. * (self.slide().items.len() % 9) as f64;
                let (w, h, fill) = match kind {
                    "highlight" => (300., 42., "#FACC15"),
                    "rect" => (236., 136., "#DBEAFE"),
                    "arrow" => (184., 44., "#2563EB"),
                    "note" => (280., 106., "#FEF3C7"),
                    _ => (408., 76., "none"),
                };
                let mut i = Item::new(new_id(), kind, [96. + d, 92. + d, w, h]);
                i.fill = fill.into();
                i.color = "#152C47".into();
                i.font_size = 24.;
                return self.insert(i);
            }
            Delete | Front => {
                let selected = &self.selected;
                self.editor.change(|d| {
                    let items = &mut d.slides[page].items;
                    let (mut picked, mut keep) = (vec![], vec![]);
                    for (index, item) in items.drain(..).enumerate() {
                        if selected.contains(&index) {
                            picked.push(item)
                        } else {
                            keep.push(item)
                        }
                    }
                    if matches!(action, Front) {
                        keep.extend(picked)
                    }
                    *items = keep;
                    Ok(())
                })?;
                if matches!(action, Front) {
                    let len = self.slide().items.len();
                    self.selected = (len - self.selected.len()..len).collect();
                } else {
                    self.selected.clear()
                }
            }
            Align(_) | Group(_) => {
                if matches!(action, Group(group) if !self.can_group(group)) {
                    return Ok(());
                }
                let ids: Vec<_> = self
                    .selected
                    .iter()
                    .map(|i| self.slide().items[*i].id.clone())
                    .collect();
                let refs: Vec<_> = ids.iter().map(String::as_str).collect();
                if let Align(a) = action {
                    self.editor.align_items(&id, &refs, a)?
                } else {
                    let group = if matches!(action, Group(true)) {
                        new_id()
                    } else {
                        String::new()
                    };
                    self.editor.group_items(&id, &refs, &group)?;
                }
            }
            Ink(value) => return self.modify(|i| i.color = value.into()),
            Fill(value) => return self.modify(|i| i.fill = value.into()),
            RotateArrow => return self.modify(|i| {
                if i.kind == "arrow" { i.rotate = (i.rotate + 90.).rem_euclid(360.); }
            }),
            Bold => {
                let bold = !self.first().is_some_and(|i| i.bold);
                return self.modify(|i| i.bold = bold);
            }
            Size(delta) => {
                return self.modify(|i| i.font_size = (i.font_size + delta).clamp(1., 512.))
            }
            Justify(value) => return self.modify(|i| i.align = value.into()),
            Crop(edge) => {
                let item = self.first().unwrap();
                let crop = edge.map(|n| {
                    let mut crop = item.crop.unwrap_or_default();
                    crop[n] += 0.05;
                    crop
                });
                self.editor.crop(&id, &item.id.clone(), crop)?;
            }
        }
        if matches!(
            action,
            Add | Duplicate | Remove | Shift(_) | Undo | Redo | Delete | Front
        ) {
            self.rebind();
        }
        self.dirty = true;
        Ok(())
    }
}
