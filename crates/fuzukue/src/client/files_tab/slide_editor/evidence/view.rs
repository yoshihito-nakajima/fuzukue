use super::*;
use gpui_kit::{
    base::FocusTrapElement as _,
    component::{
        scroll::{ScrollableElement as _, ScrollbarAxis},
        v_flex, ActiveTheme as _,
    },
    img, rgb, rgba, AnyElement, ClickEvent, Div, FontWeight, MouseButton, ObjectFit, Role,
    Stateful,
};

const BLUE: u32 = 0x1d4ed8;
const ZOOM: [(f32, &str); 5] = [
    (1., "100%"),
    (1.5, "150%"),
    (2., "200%"),
    (3., "300%"),
    (4., "400%"),
];
const FIGURE_COLUMN: f32 = 384.;

impl Workspace {
    fn evidence_link(&self, link: &Link, badge: bool, cx: &Context<Self>) -> Stateful<Div> {
        let item = link.item;
        let id = if badge { &link.badge_id } else { &link.chip_id };
        let accent = cx.theme().accent;
        h_flex()
            .id(id.clone())
            .debug_selector(|| id.to_string())
            .role(Role::Button)
            .aria_label(link.description.clone())
            .aria_description(self.locale.text("slides-evidence"))
            .tab_index(0)
            .flex_none()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .focus_visible(|style| style.border_color(rgb(BLUE)))
            .cursor_pointer()
            .occlude()
            // Neither a field blur nor a canvas mouse-down may precede opening.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    this.open_evidence(Some(item), w, cx);
                }
            }))
            .when(badge, |b| {
                b.absolute()
                    .size(px(26.))
                    .justify_center()
                    .bg(rgb(BLUE))
                    .text_color(rgb(0xffffff))
                    .hover(|s| s.bg(rgb(0x1e40af)))
                    .text_sm()
                    .child(link.number.clone())
            })
            .when(!badge, |b| {
                b.h(px(30.))
                    .max_w(px(180.))
                    .px_2()
                    .gap_1()
                    .text_sm()
                    .hover(move |s| s.bg(accent))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::BOLD)
                            .child(link.number.clone()),
                    )
                    .child(div().min_w_0().truncate().child(link.title.clone()))
            })
    }

    pub(in super::super) fn evidence_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let book = self.model.book.as_ref()?;
        let label = self.locale.text("slides-evidence-all");
        let all = Self::strip_button("slides-evidence", label, label, None, !self.busy(), cx)
            .bg(cx.theme().accent)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    this.open_evidence(None, window, cx);
                }
            }));
        Some(
            h_flex()
                .id("slides-evidence-links")
                .w_full()
                .min_w_0()
                .flex_none()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(all)
                .child(
                    h_flex()
                        .id("slides-evidence-items")
                        .min_w_0()
                        .flex_1()
                        .overflow_x_scroll()
                        .gap_1()
                        .children(
                            book.links[self.model.page]
                                .iter()
                                .map(|link| self.evidence_link(link, false, cx)),
                        ),
                )
                .into_any_element(),
        )
    }

    // Markers are siblings of objects. Never cover an object, its resize
    // grip or a text editor. The scrollable row also covers dense layouts.
    pub(in super::super) fn evidence_badges(
        &self,
        mut slide: Stateful<Div>,
        f: f32,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let Some(book) = &self.model.book else {
            return slide;
        };
        if self.drag.is_some() || matches!(self.field, Some((Field::Text, _))) {
            return slide;
        }
        let items = &self.model.slide().items;
        let mut placed = [(0f32, 0f32); 48];
        let mut count = 0;
        for link in book.links[self.model.page].iter().take(placed.len()) {
            let i = &items[link.item];
            let y = (i.y + i.h / 2.) as f32 * f - 13.;
            if y < 0. || y + 26. > 540. * f {
                continue;
            }
            let candidates = [(i.x + i.w) as f32 * f + 6., i.x as f32 * f - 32.];
            let Some(x) = candidates.into_iter().find(|&x| {
                x >= 0.
                    && x + 26. <= 960. * f
                    && placed[..count]
                        .iter()
                        .all(|(a, b)| (a - x).abs() >= 28. || (b - y).abs() >= 28.)
                    && items.iter().all(|other| {
                        model::background(other)
                            || x >= (other.x + other.w) as f32 * f + 5.
                            || x + 31. <= other.x as f32 * f
                            || y >= (other.y + other.h) as f32 * f + 5.
                            || y + 31. <= other.y as f32 * f
                    })
            }) else {
                continue;
            };
            placed[count] = (x, y);
            count += 1;
            slide = slide.child(self.evidence_link(link, true, cx).top(px(y)).left(px(x)));
        }
        slide
    }

    pub(in super::super) fn evidence_popup(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let p = self.popup.as_ref()?;
        let name = self.locale.text("slides-evidence");
        let close = self.locale.text("slides-evidence-close");
        let questions = lesson_label(self.locale, "questions");
        let (current, tab) = (p.current, p.tab);
        let source = |id, glyph, index: usize| {
            Self::strip_button(id, self.locale.text(id), glyph, None, true, cx).on_click(
                cx.listener(move |this, event: &ClickEvent, w, cx| {
                    if event.standard_click() {
                        this.show_evidence(index, tab, w, cx);
                    }
                }),
            )
        };
        let n = p.ids.len();
        let header = h_flex()
            .w_full()
            .gap_1()
            .flex_none()
            .flex_wrap()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .child(name),
            )
            .when(n > 1 && p.directory.is_none(), |h| {
                h.child(source(
                    "slides-evidence-previous",
                    "←",
                    (current + n - 1) % n,
                ))
                .child(
                    div()
                        .id("slides-evidence-position")
                        .role(Role::Status)
                        .text_sm()
                        .child(p.position.clone()),
                )
                .child(source("slides-evidence-next", "→", (current + 1) % n))
            })
            .child(
                Self::strip_button(
                    "slides-evidence-questions",
                    questions,
                    questions,
                    Some(p.directory.is_some()),
                    true,
                    cx,
                )
                .on_click(cx.listener(|this, event: &ClickEvent, w, cx| {
                    if event.standard_click() {
                        this.toggle_questions(w, cx);
                    }
                })),
            )
            .child(
                Self::strip_button("slides-evidence-close", close, close, None, true, cx)
                    .bg(cx.theme().muted)
                    .on_click(cx.listener(|this, event: &ClickEvent, w, cx| {
                        if event.standard_click() {
                            this.close_evidence(w, cx);
                        }
                    })),
            );
        let tabs = h_flex()
            .flex_none()
            .w_full()
            .flex_wrap()
            .gap_1()
            .children(Tab::ALL.map(|next| {
                let text = next.label(self.locale);
                Self::strip_button(next.key(), text, text, Some(tab == next), true, cx).on_click(
                    cx.listener(move |this, event: &ClickEvent, w, cx| {
                        if event.standard_click() {
                            this.show_evidence(current, next, w, cx);
                        }
                    }),
                )
            }));
        let article = &p.article;
        // A portrait chart and its caption fit side by side on a desktop.
        // Keep full width for narrow panes, magnification and PDF pages.
        let wide_figure = tab.shows_figure()
            && p.pdf.is_none()
            && self.width >= 800.
            && (tab == Tab::Lesson || self.model.book.as_ref()?.figures.contains_key(p.id()));
        let alongside = wide_figure && p.zoom == 0;
        let fit = if wide_figure {
            FIGURE_COLUMN
        } else {
            (self.width.min(880.) - 46.).max(1.)
        };
        let body =
            v_flex()
                .id("slides-evidence-body")
                .debug_selector(|| "slides-evidence-body".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .gap_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .py_3()
                .overflow_scroll()
                .track_scroll(&p.scroll)
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .font_weight(FontWeight::BOLD)
                        .child(article.title.clone()),
                )
                .when(tab != Tab::Lesson, |body| {
                    body.child(self.locator(article, cx))
                })
                .when(tab == Tab::Lesson && p.zoom > 0, |body| {
                    body.child(self.figure(p, fit, cx))
                })
                .when_some(p.lesson.as_ref(), |body, lesson| {
                    body.child(self.lesson(p, lesson, fit, alongside, cx))
                })
                .when(tab == Tab::Figure && alongside, |body| {
                    body.child(
                        div()
                            .flex()
                            .w_full()
                            .flex_none()
                            .gap_4()
                            .child(div().flex_none().w(px(fit)).child(self.figure(p, fit, cx)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.article_text(article, cx)),
                            ),
                    )
                })
                .when(
                    !alongside && tab != Tab::Lesson && tab != Tab::Glossary,
                    |body| {
                        body.when(tab == Tab::Figure, |body| {
                            body.child(self.figure(p, fit, cx))
                        })
                        .child(self.article_text(article, cx))
                    },
                )
                .when(tab == Tab::Glossary, |body| {
                    body.children(article.blocks.iter().enumerate().map(
                        |(index, (label, text))| {
                            let id = format!("slides-evidence-definition-{index}");
                            Self::article_block(label.clone(), text.clone())
                                .id(id.clone())
                                .debug_selector(move || id.clone())
                        },
                    ))
                    .child(self.source_link(article, cx))
                })
                .scrollbar(&p.scroll, ScrollbarAxis::Both);
        Some(
            div()
                .id("slides-evidence-dialog")
                .debug_selector(|| "slides-evidence-dialog".into())
                .role(Role::Dialog)
                .aria_label(name)
                .tab_group()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x0f172a88))
                .flex()
                .justify_center()
                .p_2()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    v_flex()
                        .size_full()
                        .max_w(px(864.))
                        .min_h_0()
                        .min_w_0()
                        .gap_2()
                        .p_3()
                        .rounded_lg()
                        .shadow_lg()
                        .bg(cx.theme().background)
                        .border_1()
                        .border_color(cx.theme().border)
                        .child(header)
                        .when(p.directory.is_none(), |frame| frame.child(tabs).child(body))
                        .when_some(p.directory, |frame, cursor| {
                            frame.child(self.questions(p, cursor, cx))
                        }),
                )
                .focus_trap("slides-evidence-trap", &p.focus)
                .into_any_element(),
        )
    }

    fn questions(&self, p: &Popup, cursor: usize, cx: &Context<Self>) -> impl IntoElement {
        let accent = cx.theme().accent;
        v_flex()
            .id("slides-evidence-directory")
            .debug_selector(|| "slides-evidence-directory".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .gap_1()
            .overflow_y_scroll()
            .track_scroll(&p.directory_scroll)
            .children(
                self.model
                    .book
                    .as_ref()
                    .unwrap()
                    .data
                    .sections()
                    .iter()
                    .enumerate()
                    .map(|(index, section)| {
                        let id = format!("slides-evidence-question-{index}");
                        let title = format!("{}  ·  {}", section.chapter, section.title);
                        div()
                            .id(id.clone())
                            .debug_selector(move || id.clone())
                            .role(Role::Button)
                            .aria_label(title.clone())
                            .aria_toggled(if index == cursor {
                                gpui_kit::Toggled::True
                            } else {
                                gpui_kit::Toggled::False
                            })
                            .tab_index(0)
                            .flex_none()
                            .w_full()
                            .px_2()
                            .py_2()
                            .rounded_md()
                            .border_1()
                            .border_color(gpui_kit::transparent_black())
                            .when(index == cursor, |row| row.bg(accent))
                            .hover(|row| row.bg(accent))
                            .focus_visible(|row| row.border_color(rgb(BLUE)))
                            .cursor_pointer()
                            .child(title)
                            .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                                if event.standard_click() {
                                    this.choose_question(index, w, cx);
                                }
                            }))
                    }),
            )
            .scrollbar(&p.directory_scroll, ScrollbarAxis::Vertical)
    }

    fn locator(&self, article: &Article, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("slides-evidence-locator")
            .debug_selector(|| "slides-evidence-locator".into())
            .flex_none()
            .w_full()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(article.locator.clone())
    }

    fn lesson(
        &self,
        p: &Popup,
        lesson: &Lesson,
        fit: f32,
        alongside: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let label = |key| SharedString::from(lesson_label(self.locale, key));
        let (caption_label, caption) = &p.article.blocks[0];
        let source = v_flex()
            .flex_none()
            .when(alongside, |panel| panel.w(px(fit)))
            .when(!alongside, |panel| panel.w_full())
            .gap_2()
            .child(self.locator(&p.article, cx))
            .child(
                Self::article_block(caption_label.clone(), caption.clone())
                    .id("slides-evidence-lesson-caption")
                    .debug_selector(|| "slides-evidence-lesson-caption".into()),
            )
            .when(p.zoom == 0, |panel| panel.child(self.figure(p, fit, cx)))
            .children(
                p.article
                    .blocks
                    .iter()
                    .skip(1)
                    .map(|(label, text)| Self::article_block(label.clone(), text.clone())),
            )
            .child(self.source_link(&p.article, cx));
        let discussion = v_flex()
            .id("slides-evidence-lesson-text")
            .debug_selector(|| "slides-evidence-lesson-text".into())
            .min_w_0()
            .gap_3()
            .when(alongside, |panel| panel.flex_1())
            .when(!alongside, |panel| panel.w_full().flex_none())
            .child(
                v_flex()
                    .id("slides-evidence-answer")
                    .debug_selector(|| "slides-evidence-answer".into())
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .child(label("answer")),
                    )
                    .when(lesson.answers.is_empty(), |panel| {
                        panel.child(self.locale.text("slides-evidence-absent"))
                    })
                    .children(
                        lesson
                            .answers
                            .iter()
                            .cloned()
                            .map(|answer| div().child(answer)),
                    ),
            )
            .when(!lesson.terms.is_empty(), |panel| {
                panel.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .child(label("terms")),
                        )
                        .child(h_flex().w_full().flex_wrap().gap_1().children(
                            lesson.terms.iter().map(|(term, name)| {
                                let term = *term;
                                let id = format!("slides-evidence-term-{term}");
                                let accent = cx.theme().accent;
                                div()
                                    .id(id.clone())
                                    .debug_selector(move || id.clone())
                                    .role(Role::Button)
                                    .aria_label(name.clone())
                                    .tab_index(0)
                                    .min_h(px(30.))
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .text_sm()
                                    .hover(|style| style.bg(accent))
                                    .focus_visible(|style| style.border_color(rgb(BLUE)))
                                    .cursor_pointer()
                                    .child(name.clone())
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, w, cx| {
                                            if event.standard_click() {
                                                this.show_term(term, w, cx);
                                            }
                                        },
                                    ))
                            }),
                        )),
                )
            })
            .child(Self::article_block(
                Tab::Explanation.label(self.locale).into(),
                lesson.lecture.clone(),
            ));
        div()
            .flex()
            .when(!alongside, |row| row.flex_col())
            .w_full()
            .flex_none()
            .gap_4()
            .child(source)
            .child(discussion)
    }

    fn article_block(label: SharedString, text: SharedString) -> Div {
        v_flex()
            .w_full()
            .min_w_0()
            .flex_none()
            .gap_1()
            .child(
                div()
                    .w_full()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .child(label),
            )
            .child(div().w_full().text_base().line_height(px(25.)).child(text))
    }

    fn article_text(&self, article: &Article, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .flex_none()
            .gap_3()
            .children(
                article
                    .blocks
                    .iter()
                    .map(|(label, text)| Self::article_block(label.clone(), text.clone())),
            )
            .child(self.source_link(article, cx))
    }

    fn source_link(&self, article: &Article, cx: &Context<Self>) -> AnyElement {
        let label = self.locale.text("slides-evidence-url");
        if article.url.is_empty() {
            return div()
                .text_sm()
                .flex_none()
                .child(self.locale.text("slides-evidence-no-url"))
                .into_any_element();
        }
        let url = article.url.clone();
        v_flex()
            .w_full()
            .flex_none()
            .gap_1()
            .text_sm()
            .child(div().w_full().child(url.clone()))
            .child(
                Self::strip_button("slides-evidence-url", label, label, None, true, cx)
                    .bg(cx.theme().accent)
                    .on_click(move |event, _, cx| {
                        if event.standard_click() {
                            if let Ok(url) = url::Url::parse(&url) {
                                if matches!(url.scheme(), "https" | "http") && url.has_host() {
                                    cx.open_url(url.as_str());
                                }
                            }
                        }
                    }),
            )
            .into_any_element()
    }

    fn figure(&self, p: &Popup, available: f32, cx: &Context<Self>) -> AnyElement {
        let book = self.model.book.as_ref().unwrap();
        let paired = self.paired_page(cx);
        let image = match &p.pdf {
            Some(PdfPreview::Ready(doc, frame))
                if paired.as_ref().is_some_and(|(d, _)| Arc::ptr_eq(d, doc)) =>
            {
                Some(frame)
            }
            Some(_) => None,
            None => book.figures.get(p.id()),
        };
        let toggle = if p.pdf.is_none() {
            "slides-evidence-pdf"
        } else {
            "slides-evidence-figure"
        };
        let zoom = |id, text, target: usize| {
            let enabled = target < ZOOM.len();
            Self::strip_button(id, self.locale.text(id), text, None, enabled, cx).when(
                enabled,
                |b| {
                    b.on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        if let Some(p) = this.popup.as_mut().filter(|_| e.standard_click()) {
                            // An endpoint disables the active +/- button. Keep Esc
                            // and Tab routed to the dialog when it loses focus.
                            if target == 0 || target + 1 == ZOOM.len() {
                                p.focus.focus(window, cx);
                            }
                            p.zoom = target;
                            p.scroll.set_offset(Default::default());
                            cx.notify();
                        }
                    }))
                },
            )
        };
        let controls = h_flex()
            .w_full()
            .flex_none()
            .flex_wrap()
            .gap_1()
            .when(image.is_some(), |row| {
                row.child(zoom("slides-evidence-out", "−", p.zoom.wrapping_sub(1)))
                    .child(zoom(
                        "slides-evidence-fit",
                        self.locale.text("slides-evidence-fit"),
                        0,
                    ))
                    .child(zoom("slides-evidence-in", "+", p.zoom + 1))
                    .child(div().text_sm().child(ZOOM[p.zoom].1))
            })
            .when(paired.is_some() || p.pdf.is_some(), |row| {
                let text = self.locale.text(toggle);
                row.child(
                    Self::strip_button("slides-evidence-paired", text, text, None, true, cx)
                        .bg(cx.theme().accent)
                        .on_click(cx.listener(|this, event: &ClickEvent, w, cx| {
                            if event.standard_click() {
                                this.toggle_pdf(w, cx);
                            }
                        })),
                )
            });
        let mut view = v_flex()
            .flex_none()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(controls);
        if let Some(frame) = image {
            let size = frame.size(0);
            let ratio = u32::from(size.height) as f32 / u32::from(size.width) as f32;
            let width = (available * ZOOM[p.zoom].0).min(8192. / ratio);
            // Track the whole magnified width as a direct child of the scroll view.
            view = view.min_w(px(width)).child(
                img(frame.clone())
                    .id("slides-evidence-image")
                    .debug_selector(|| "slides-evidence-image".into())
                    .role(Role::Image)
                    .aria_label(p.article.title.clone())
                    .flex_none()
                    .w(px(width))
                    .h(px(width * ratio))
                    .object_fit(ObjectFit::Contain),
            );
        } else {
            let key = match &p.pdf {
                Some(PdfPreview::Loading { .. }) => "slides-loading",
                Some(_) => "slides-evidence-pdf-unavailable",
                None => "slides-evidence-no-image",
            };
            view = view.child(
                div()
                    .id(key)
                    .debug_selector(move || key.into())
                    .w_full()
                    .p_2()
                    .rounded_md()
                    .bg(cx.theme().muted)
                    .child(self.locale.text(key)),
            );
        }
        if paired.is_none() && p.pdf.is_none() {
            let key = if self.paired_pdf.is_none() {
                "slides-evidence-pair"
            } else {
                "slides-evidence-pdf-unavailable"
            };
            view = view.child(
                div()
                    .text_sm()
                    .w_full()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.locale.text(key)),
            );
        }
        view.into_any_element()
    }
}
