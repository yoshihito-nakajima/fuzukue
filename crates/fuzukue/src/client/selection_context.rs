//! A single, explicit snapshot belongs to a thread draft, never to the active tab.
use super::*;
use crate::document_content::DocumentFile;
use fuzukue_server_protocol::source_reference::{
    project_scope, SourceKind, SourceLocator, SourceReference, SourceRevision,
};
use gpui_kit::base::ElementExt as _;

pub(crate) const UNSAVED: &str = "selection-unsaved";
pub(crate) const INVALID: &str = "selection-invalid";
pub(crate) type Pin = std::result::Result<Target, &'static str>;

pub(crate) fn supports_text(path: &str) -> bool {
    [".txt", ".md", ".tex", ".rs", ".lean"]
        .iter()
        .any(|ext| path.ends_with(ext))
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) reference: SourceReference,
    detail: String,
}

impl Target {
    pub(crate) fn new(
        file: &DocumentFile,
        revision: SourceRevision,
        kind: SourceKind,
        at: SourceLocator,
        detail: &str,
    ) -> Pin {
        if file.locator.root_id == fuzukue_server_protocol::ENVIRONMENT_DOCUMENT_ROOT
            || file
                .locator
                .relative_path
                .split('/')
                .any(|p| p.is_empty() || p.starts_with('.'))
        {
            return Err(INVALID);
        }
        let reference = SourceReference::new(
            project_scope(&file.locator),
            file.id.clone(),
            kind,
            revision,
            at,
            None,
        )
        .map_err(|_| INVALID)?;
        let name = file.locator.relative_path.rsplit('/').next().unwrap_or_default();
        let detail = format!("{name}  {detail}")
            .chars()
            .filter(|c| !c.is_control())
            .take(96)
            .collect();
        Ok(Self { reference, detail })
    }
}

pub(crate) fn summary(locale: Locale, reference: &SourceReference) -> String {
    let location = match reference.locator() {
        SourceLocator::PdfPage { page, region, .. } => {
            if let Some(r) = region {
                let [x, y, right, bottom] = [r.left, r.top, r.right, r.bottom].map(|v| f32::from(v) * 100.);
                format!(
                    "{} {page} ({x:.1}%, {y:.1}% – {right:.1}%, {bottom:.1}%)",
                    locale.text("selection-region")
                )
            } else {
                format!("{} {page}", locale.text("selection-page"))
            }
        }
        SourceLocator::Slide { id, item } => {
            let mut label = format!("{} {id}", locale.text("selection-slide"));
            if let Some(item) = item {
                label.push_str(&format!(" · {} {item}", locale.text("selection-item")));
            }
            label
        }
        SourceLocator::Evidence { id, on: Some(on), .. } => format!(
            "{} {id} · {} {} · {} {}",
            locale.text("selection-section"),
            locale.text("selection-slide"),
            on.slide,
            locale.text("selection-item"),
            on.item
        ),
        SourceLocator::Section { id } => format!("{} {id}", locale.text("selection-section")),
        SourceLocator::Utf8Span { start, end } => format!("{} {start}–{end}", locale.text("selection-span")),
        _ => locale.text("selection-add").into(),
    };
    format!("{location} · {}", &reference.revision().as_str()[..8])
}

impl Client {
    pub(crate) fn pin_selection(&mut self, thread: &str, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(thread) {
            return;
        }
        let Some(surface) = self.displayed_document(cx) else {
            return;
        };
        let draft = &self.drafts[thread];
        if draft.selection.is_some()
            || draft.post.as_ref().is_some_and(|p| p.sending)
            || self.pending_answer(draft).is_some()
            || draft.followup_edit.is_some()
        {
            return;
        }
        let target = surface.viewer.read(cx).chat_selection(cx);
        let draft = self.drafts.get_mut(thread).unwrap();
        match target {
            Ok(target) => {
                draft.selection = Some(target);
                draft.error = None;
            }
            Err(key) => draft.error = Some(self.locale.text(key).into()),
        }
        cx.notify();
    }

    pub(super) fn selection_row(&self, id: &str, sending: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let draft = self.drafts.get(id)?;
        let thread = id.to_owned();
        let row = h_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .flex_none()
            .text_sm()
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .keep_text_selection("selection-context-controls");
        let answering = self.pending_answer(draft).is_some() || draft.followup_edit.is_some();
        if let Some(target) = &draft.selection {
            let busy = self.transcript.as_ref().is_some_and(|t| t.active);
            let label = summary(self.locale, &target.reference);
            let hint = if answering || busy {
                self.locale.text("selection-wait")
            } else {
                ""
            };
            let description = format!("{hint} {label}  {}", target.detail);
            let pinned = target.clone();
            return Some(
                row.child(
                    div()
                        .id("selection-target")
                        .debug_selector(|| "selection-target".into())
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(description.clone()),
                )
                .child(
                    touch_button("selection-remove")
                        .ghost()
                        .flex_none()
                        .debug_selector(|| "selection-remove".into())
                        .label(self.locale.text("selection-remove"))
                        .tooltip(description)
                        .disabled(sending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.selected.as_ref() != Some(&thread) {
                                return;
                            }
                            let draft = this.drafts.get_mut(&thread).unwrap();
                            if draft.selection.as_ref() == Some(&pinned)
                                && !draft.post.as_ref().is_some_and(|p| p.sending)
                            {
                                draft.selection = None;
                                draft.error = None;
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
            );
        }
        let surface = self.displayed_document(cx)?;
        Some(
            row.child(
                touch_button("selection-add")
                    .ghost()
                    .debug_selector(|| "selection-add".into())
                    .label(self.locale.text("selection-add"))
                    .disabled(sending || answering)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !window.has_marked_text(cx)
                            && this
                                .displayed_document(cx)
                                .is_some_and(|v| v.viewer == surface.viewer)
                        {
                            this.pin_selection(&thread, cx);
                        }
                    })),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuzukue_server_protocol::DocumentLocator;

    #[test]
    fn selection_context_freezes_the_real_request_and_retry_key() {
        let file = DocumentFile {
            id: "sample".into(),
            locator: DocumentLocator {
                toryo_id: "host".into(),
                root_id: "project".into(),
                relative_path: "private/f.txt".into(),
            },
        };
        let target = Target::new(
            &file,
            SourceRevision::from_bytes(b"abc"),
            SourceKind::Text,
            SourceLocator::Utf8Span { start: 0, end: 1 },
            "a",
        )
        .unwrap();
        let send =
            |previous, selection| Post::prepare(previous, "this?".into(), vec!["photo".into()], selection);
        let post = send(None, Some(target.clone()));
        let request = serde_json::to_value(post.request("thread")).unwrap();
        assert_eq!(request["op"], "post_selection");
        assert_eq!(
            request["selection"],
            serde_json::to_value(&target.reference).unwrap()
        );
        assert_eq!(request["attachment_ids"][0], "photo");
        assert!(!request.to_string().contains("private"));
        assert_eq!(post.id, send(Some(&post), Some(target)).id);
        let plain = send(Some(&post), None);
        assert_ne!(post.id, plain.id);
        assert!(matches!(plain.request("thread"), Request::PostMessage { .. }));
    }
}
