use super::*;
use crate::selection_context::{Pin, Target, INVALID, UNSAVED};
use fuzukue_server_protocol::source_reference::{
    PdfRegion, SourceKind, SourceLocator, SourceRevision, MAX_SOURCE_EXCERPT_BYTES,
};

fn region(rects: &[gpui_pdf::NormRect]) -> Option<PdfRegion> {
    let first = rects.first()?;
    let (mut l, mut t, mut r, mut b) = (first.x, first.y, first.x + first.w, first.y + first.h);
    for rect in rects {
        l = l.min(rect.x);
        t = t.min(rect.y);
        r = r.max(rect.x + rect.w);
        b = b.max(rect.y + rect.h);
    }
    Some(PdfRegion {
        left: l.try_into().ok()?,
        top: t.try_into().ok()?,
        right: r.min(1.).try_into().ok()?,
        bottom: b.min(1.).try_into().ok()?,
    })
}

impl Viewer {
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn check_selection_context_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::input::EditorState;
        let text = "a庭と霧";
        self.study = None;
        let remote = self.remote.as_mut().unwrap();
        remote.file.locator.relative_path = "a.txt".into();
        remote.revision = Some(SourceRevision::from_bytes(text.as_bytes()).as_str().into());
        let editor = cx.new(|cx| EditorState::new(window, cx).default_value(text.to_owned()));
        remote.view_text = Some(editor.clone());
        assert!(self.chat_selection(cx).is_err());
        editor.update(cx, |state, cx| {
            state.set_selected_range_with_direction(1..4, true, cx)
        });
        let pin = self.chat_selection(cx).unwrap();
        assert_eq!(
            pin.reference.locator(),
            &SourceLocator::Utf8Span { start: 1, end: 4 }
        );
        self.remote.as_mut().unwrap().revision = Some(SourceRevision::from_bytes(b"old").as_str().into());
        assert_eq!(self.chat_selection(cx).err(), Some(UNSAVED));
    }

    pub(crate) fn chat_selection(&self, cx: &App) -> Pin {
        if self.modes.task.is_some() || self.modes.presenting || self.rename_pending || self.saving() {
            return Err(INVALID);
        }
        if matches!(
            self.modes.surface,
            Surface::Material | Surface::Edit | Surface::Compare
        ) {
            return self.modes.deck.as_ref().ok_or(INVALID)?.read(cx).chat_selection();
        }
        let remote = self.remote.as_ref().ok_or(UNSAVED)?;
        let revision =
            SourceRevision::try_from(remote.revision.clone().ok_or(INVALID)?).map_err(|_| INVALID)?;
        let file = &remote.file;
        if self.modes.surface == Surface::Reader {
            if let Some(s) = &self.study {
                if self.has_unsaved_changes(cx) || self.modes.manuscript.is_some() {
                    return Err(UNSAVED);
                }
                if self.workspace.as_ref().and_then(|w| w.source_input()).is_some() {
                    return Err(INVALID);
                }
                let section = s.current();
                return Target::new(
                    file,
                    revision,
                    SourceKind::Study,
                    SourceLocator::Section {
                        id: section.id.clone(),
                    },
                    section.figure.as_deref().unwrap_or(&section.title),
                );
            }
        }
        if let Some(pdf) = self.remote_pdf() {
            let view = pdf.read(cx);
            let current = view.reading_position().ok_or(INVALID)?.page;
            let area = if view.has_text_selection() {
                let (page, selection) = view.selected_highlight().ok_or(INVALID)?;
                if page != current {
                    return Err(INVALID);
                }
                Some(region(&selection.rects).ok_or(INVALID)?)
            } else if let Some((page, rect)) = remote.chat_area {
                if page != current {
                    return Err(INVALID);
                }
                Some(region(&[rect]).ok_or(INVALID)?)
            } else {
                None
            };
            let page = u32::try_from(current + 1)
                .ok()
                .and_then(std::num::NonZeroU32::new)
                .ok_or(INVALID)?;
            return Target::new(
                file,
                revision,
                SourceKind::Pdf,
                SourceLocator::PdfPage {
                    page,
                    region: area,
                    figure: None,
                },
                "",
            );
        }
        if self.has_unsaved_changes(cx) {
            return Err(UNSAVED);
        }
        let editor = remote
            .view_text
            .as_ref()
            .or_else(|| self.workspace.as_ref()?.source_input())
            .ok_or("selection-text")?
            .read(cx);
        let text = editor.text().to_string();
        if SourceRevision::from_bytes(text.as_bytes()) != revision {
            return Err(UNSAVED);
        }
        let range = editor.selected_range();
        let selected = text
            .get(range.clone())
            .filter(|s| !s.trim().is_empty() && s.len() <= MAX_SOURCE_EXCERPT_BYTES)
            .ok_or("selection-text")?;
        Target::new(
            file,
            revision,
            SourceKind::Text,
            SourceLocator::Utf8Span {
                start: range.start.try_into().map_err(|_| INVALID)?,
                end: range.end.try_into().map_err(|_| INVALID)?,
            },
            selected,
        )
    }
}
