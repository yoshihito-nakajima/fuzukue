use super::*;
use gpui_kit::{canvas, ClickEvent};

impl Viewer {
    fn reader_actions(&self, cx: &Context<Self>) -> Vec<Button> {
        let mut actions = vec![];
        for (id, key, target) in [
            ("study-mode-edit", "slides-mode-edit", Surface::Edit),
            (
                "study-mode-present",
                "slides-mode-present",
                Surface::Present,
            ),
            (
                "study-show-slides",
                "document-modes-slides",
                Surface::Material,
            ),
        ] {
            if target == Surface::Material && self.modes.deck.is_none() {
                continue;
            }
            actions.push(
                touch_button(id)
                    .label(self.locale().text(key))
                    .outline()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_surface(target, window, cx)
                    })),
            );
        }
        actions
    }

    fn mode_strip(&self, cx: &Context<Self>) -> impl IntoElement {
        let locale = self.locale();
        let active = self.modes.surface;
        let enabled = self.modes.task.is_none() && !self.deck_busy(cx);
        let button = |id, key, selected: Option<bool>, target| {
            let text = locale.text(key);
            Workspace::strip_button(id, text, text, selected, enabled, cx)
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.standard_click() {
                        this.choose_surface(target, window, cx);
                    }
                }))
                .into_any_element()
        };
        let [material, edit, present] = if let Some(deck) = &self.modes.deck {
            let view = cx.weak_entity();
            deck.read(cx).mode_buttons(
                matches!(active, Surface::Material | Surface::Edit) || self.modes.presenting,
                move |mode, window, cx| {
                    let _ =
                        view.update(cx, |this, cx| this.choose_surface(mode.into(), window, cx));
                },
                cx,
            )
        } else {
            [Slides::Read, Slides::Edit, Slides::Present]
                .map(|mode| button(mode.key(), mode.key(), Some(false), mode.into()))
        };
        div()
            .id("document-modes")
            .debug_selector(|| "document-modes".into())
            .role(gpui_kit::Role::Group)
            .aria_label(locale.text("editor-study-modes"))
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .w_full()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(button(
                "document-pdf",
                "editor-study-pdf",
                Some(matches!(active, Surface::Pdf | Surface::Reader)),
                Surface::Pdf,
            ))
            .child(material)
            .child(button(
                "document-compare",
                "editor-study-mode-compare",
                Some(active == Surface::Compare),
                Surface::Compare,
            ))
            .child(edit)
            .child(present)
            .when(self.study.is_some(), |row| {
                row.child(button(
                    "document-study",
                    "document-modes-study",
                    None,
                    Surface::Reader,
                ))
            })
            .when_some(self.modes.deck.as_ref(), |row, deck| {
                let label = locale.text(if self.is_slide_host() {
                    "slides-back"
                } else {
                    "document-modes-close"
                });
                let deck = deck.clone();
                row.child(
                    Workspace::strip_button("slides-back", label, label, None, enabled, cx)
                        .on_click(move |event, window, cx| {
                            if enabled && event.standard_click() {
                                deck.update(cx, |w, cx| w.exit(window, cx));
                            }
                        }),
                )
            })
    }

    fn choices(&self, pdf: bool, cx: &Context<Self>) -> impl IntoElement {
        let locale = self.locale();
        let label = if pdf {
            "document-modes-pick-pdf"
        } else if self.study.is_some() {
            "document-modes-pick-deck"
        } else {
            "document-modes-pick-material"
        };
        let create = if self.study.is_some() {
            "slides-from"
        } else {
            "document-modes-create-pdf"
        };
        let action = |id, key, host| {
            let text = locale.text(key);
            Workspace::strip_button(id, text, text, None, true, cx).on_click(cx.listener(
                move |this, e: &ClickEvent, window, cx| {
                    if e.standard_click() {
                        this.pick_pair(pdf, host, window, cx);
                    }
                },
            ))
        };
        div()
            .id("document-choices")
            .debug_selector(|| "document-choices".into())
            .w_full()
            .flex()
            .flex_col()
            .flex_none()
            .p_2()
            .gap_1()
            .bg(cx.theme().muted)
            .text_sm()
            .child(locale.text(label))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .child(action("document-local", "document-modes-local", false))
                    .when(self.address().is_some(), |row| {
                        row.child(action("document-files", "document-modes-files", true))
                    })
                    .when(!pdf, |row| {
                        let text = locale.text(create);
                        row.child(
                            Workspace::strip_button("document-create", text, text, None, true, cx)
                                .bg(cx.theme().accent)
                                .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                                    if e.standard_click() {
                                        this.create_material(window, cx);
                                    }
                                })),
                        )
                        .child(
                            touch_button("document-cancel")
                                .ghost()
                                .label(locale.text("fuzukue-client-cancel"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.modes.request = None;
                                    this.modes.error = None;
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }

    fn pdf_pane(&self, cx: &Context<Self>) -> impl IntoElement {
        let body = if let Some(pdf) = &self.modes.pdf {
            Some(pdf.clone().into_any_element())
        } else if self.remote_pdf().is_some() {
            self.remote_body(cx)
        } else {
            self.study
                .as_ref()
                .and_then(|s| self.study_pdf_body(s, cx))
                .map(|d| d.into_any_element())
        };
        let missing = body.is_none()
            || self
                .modes
                .pdf
                .as_ref()
                .is_some_and(|pdf| pdf.read(cx).load_error().is_some());
        div()
            .id("document-pdf-pane")
            .debug_selector(|| "document-pdf-pane".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(missing, |pane| {
                pane.when_some(self.study.as_ref(), |pane, study| {
                    pane.child(self.study_pdf_fallback(study.pdf_fallback_label(), cx))
                })
                .child(self.choices(true, cx))
            })
            .children(body)
    }

    pub(in crate::rich_document) fn document_modes_body(
        &self,
        wide: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.read_only
            || (self.modes.deck.is_none() && self.study.is_none() && self.remote_pdf().is_none())
        {
            return None;
        }
        let reader = self
            .study
            .as_ref()
            .filter(|_| self.modes.surface == Surface::Reader);
        let root = div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .when(reader.is_none(), |root| root.child(self.mode_strip(cx)))
            .when(self.modes.task.is_some(), |root| {
                root.child(self.locale().text("slides-loading"))
            })
            .when_some(self.modes.error.as_ref(), |root, e| {
                root.child(div().px_2().text_sm().child(e.clone()))
            })
            .when(
                self.modes.request.is_some() && self.modes.task.is_none(),
                |root| root.child(self.choices(false, cx)),
            );
        if let Some(study) = reader {
            return Some(
                root.child(self.study_reader_with_mode_actions(
                    study,
                    wide,
                    self.reader_actions(cx),
                    cx,
                ))
                .into_any_element(),
            );
        }
        let surface = self.modes.surface;
        let view = cx.weak_entity();
        // Document tabs already subtract the sidebar and reference pane. A
        // Files pane may instead occupy just the right edge of a wide window.
        let width = self.modes.width;
        let side_by_side = if self.is_slide_host() {
            width >= px(860.)
        } else {
            wide
        };
        let layout = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if bounds.size.width != width {
                    window.defer(cx, move |_, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.modes.width = bounds.size.width;
                            cx.notify();
                        });
                    });
                }
            },
        )
        .absolute()
        .size_full();
        let compare = surface == Surface::Compare;
        let show_pdf = compare || matches!(surface, Surface::Reader | Surface::Pdf);
        let content = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(!side_by_side, |v| v.flex_col())
            .when(compare, |v| v.gap_1())
            .when(show_pdf, |v| v.child(self.pdf_pane(cx)))
            .when(compare || !show_pdf, |v| {
                v.child(
                    div()
                        .id("document-material-pane")
                        .debug_selector(|| "document-material-pane".into())
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .children(self.modes.deck.clone()),
                )
            });
        Some(
            root.when(self.is_slide_host(), |root| root.child(layout))
                .child(content)
                .into_any_element(),
        )
    }
}
