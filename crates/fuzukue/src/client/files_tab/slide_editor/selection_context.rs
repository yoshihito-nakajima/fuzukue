use super::*;
use crate::selection_context::{Pin, Target, INVALID, UNSAVED};
use fuzukue_server_protocol::source_reference::{SourceKind, SourceLocator, SourceRevision};

pub(super) struct Origin {
    pub(super) file: Option<DocumentFile>,
    revision: SourceRevision,
    // Host imports start "dirty" because Save As has no destination yet.
    // Compare content separately to detect edits, including after Save As.
    initial: SourceRevision,
}

impl Origin {
    pub(super) fn new(revision: SourceRevision, deck: &Deck) -> Result<Self> {
        Ok(Self {
            file: None,
            revision,
            initial: fingerprint(deck)?,
        })
    }
}

fn fingerprint(deck: &Deck) -> Result<SourceRevision> {
    Ok(SourceRevision::from_bytes(&serde_json::to_vec(deck)?))
}

impl Loaded {
    pub(crate) fn with_source(mut self, file: DocumentFile) -> Self {
        if let Some(origin) = &mut self.3 {
            origin.file = Some(file);
        }
        self
    }
}

impl Workspace {
    pub(crate) fn chat_selection(&self) -> Pin {
        let origin = self.origin.as_ref().ok_or(UNSAVED)?;
        let file = origin.file.as_ref().ok_or(UNSAVED)?;
        if self.busy
            || self.has_draft()
            || self.drag.is_some()
            || self.mode() == Mode::Present
            || fingerprint(self.model.deck()).map_err(|_| INVALID)? != origin.initial
        {
            return Err(UNSAVED);
        }
        let slide = self.model.slide();
        if let Some(popup) = &self.popup {
            let (index, id) = popup
                .pinned_evidence(self.model.page, slide, self.model.book.as_ref().ok_or(INVALID)?)
                .ok_or("selection-one")?;
            let item = &slide.items[index];
            if item.kind == "note" || model::background(item) {
                return Err(INVALID);
            }
            let on = fuzukue_server_protocol::source_reference::SlideItem {
                slide: slide.id.clone(),
                item: item.id.clone(),
            };
            return Target::new(
                file,
                origin.revision.clone(),
                SourceKind::Slide,
                SourceLocator::Evidence {
                    id: id.into(),
                    on: Some(on),
                    field: None,
                },
                &slide.title,
            );
        }
        // Read mode keeps a hidden editor selection for the return to Edit.
        let item = if self.mode() == Mode::Read {
            None
        } else if self.model.selected.len() > 1 {
            return Err("selection-one");
        } else {
            self.model.first()
        };
        let detail = match item {
            Some(i) if i.kind == "note" || model::background(i) => return Err(INVALID),
            Some(i) => format!(
                "#{} {}",
                self.model.page + 1,
                i.text.chars().take(40).collect::<String>()
            ),
            None => format!("#{} {}", self.model.page + 1, slide.title),
        };
        Target::new(
            file,
            origin.revision.clone(),
            SourceKind::Slide,
            SourceLocator::Slide {
                id: slide.id.clone(),
                item: item.map(|i| i.id.clone()),
            },
            &detail,
        )
    }
}
