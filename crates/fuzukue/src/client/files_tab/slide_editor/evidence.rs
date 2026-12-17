//! Private, read-only study data. The stage window never renders this layer.
use super::*;
use fuzukue_reading::{
    deck::{read_evidence, Evidence},
    study::Section,
};
use gpui_kit::{KeyDownEvent, RenderImage, ScrollHandle, SharedString, Task};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[cfg(all(target_os = "macos", feature = "study-window-check"))]
mod capture;
mod view;
#[cfg(all(target_os = "macos", feature = "study-window-check"))]
pub(super) use capture::capture;
#[cfg(test)]
mod tests;

#[cfg(any(test, all(target_os = "macos", feature = "study-window-check")))]
pub(super) const FIXTURE: &[u8] =
    include_bytes!("../../../../../../tests/fixtures/study-reader/evidence.slides.json");

#[cfg(any(test, all(target_os = "macos", feature = "study-window-check")))]
fn lesson_fixture() -> Result<Loaded> {
    let mut deck = fuzukue_reading::deck::parse(std::str::from_utf8(FIXTURE)?)?;
    let sections = deck.extra.get_mut("evidence_study").unwrap()["sections"]
        .as_array_mut()
        .unwrap();
    for n in 4..=19 {
        sections.push(serde_json::json!({
            "id": format!("question-{n}"),
            "chapter": "実習問題 · Practice",
            "title": format!("観測地点 {n} の水位は？ · What was the water level at station {n}?"),
            "source": {
                "title": "Blue Bay station log (synthetic)",
                "location": format!("Station {n}, morning entry"),
                "rights": "書誌のみ。本文・図版は収録不可。"
            },
            "lecture": "Use the WATER LEVEL at the recorded time. Compare values taken at the same hour."
        }));
    }
    deck.slides[1].items[2].extra.insert(
        "evidence_sections".into(),
        serde_json::json!(["peak", "chart", "question-19"]),
    );
    Loaded::new(deck, None)
}

pub(super) struct Book {
    data: Evidence,
    // Indexed by slide, in stacking order. Rendering does not call for_item.
    links: Vec<Vec<Link>>,
    answers: HashMap<String, Vec<(usize, usize)>>,
    figures: Pictures,
}

struct Link {
    item: usize,
    chip_id: SharedString,
    badge_id: SharedString,
    number: SharedString,
    title: SharedString,
    description: SharedString,
}

impl Book {
    pub(super) fn load(deck: &Deck) -> Result<Option<Self>> {
        let Some(data) = read_evidence(deck)? else {
            return Ok(None);
        };
        // Same bounded loader as the slide previews, on the import worker.
        // The reader also bounds the sum of original figure pixels to 24 MP.
        let mut figures = Pictures::new();
        for s in data.sections() {
            if let Some(figure) = data.figure(&s.id) {
                figures.insert(s.id.clone(), storage::preview(&figure.src, 2560)?);
            }
        }
        let mut book = Self {
            data,
            links: Vec::new(),
            answers: HashMap::new(),
            figures,
        };
        book.bind(deck);
        Ok(Some(book))
    }

    pub(super) fn bind(&mut self, deck: &Deck) {
        self.answers.clear();
        self.links = deck
            .slides
            .iter()
            .enumerate()
            .map(|(page, slide)| {
                let mut links = Vec::new();
                for (item, obj) in slide.items.iter().enumerate() {
                    let sections = self.data.for_item(slide, obj);
                    // A slide-level fallback locates study material, but does
                    // not designate a particular box as the authored answer.
                    if obj.extra.contains_key("evidence_sections") && !obj.text.trim().is_empty() {
                        for section in &sections {
                            self.answers
                                .entry(section.id.clone())
                                .or_default()
                                .push((page, item));
                        }
                    }
                    if let Some(first) = sections.first() {
                        let title = if obj.text.trim().is_empty() {
                            &first.title
                        } else {
                            &obj.text
                        };
                        let title = title.trim().chars().take(48).collect::<String>();
                        let number = (links.len() + 1).to_string();
                        links.push(Link {
                            item,
                            chip_id: format!("slides-evidence-item-{item}").into(),
                            badge_id: format!("slides-evidence-badge-{item}").into(),
                            description: format!("{number}  {title}").into(),
                            number: number.into(),
                            title: title.into(),
                        });
                    }
                }
                links
            })
            .collect();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Lesson,
    Figure,
    Original,
    Translation,
    Explanation,
    Glossary,
}

impl Tab {
    const ALL: [Self; 6] = [
        Self::Lesson,
        Self::Figure,
        Self::Original,
        Self::Translation,
        Self::Explanation,
        Self::Glossary,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Lesson => "slides-evidence-lesson",
            Self::Figure => "slides-evidence-figure",
            Self::Original => "slides-evidence-original",
            Self::Translation => "slides-evidence-translation",
            Self::Explanation => "slides-evidence-explanation",
            Self::Glossary => "slides-evidence-glossary",
        }
    }

    fn label(self, locale: Locale) -> &'static str {
        if self == Self::Lesson {
            lesson_label(locale, "lesson")
        } else {
            locale.text(self.key())
        }
    }

    fn shows_figure(self) -> bool {
        matches!(self, Self::Lesson | Self::Figure)
    }
}

fn lesson_label(locale: Locale, key: &str) -> &'static str {
    let (ja, en) = match key {
        "lesson" => ("学習", "Lesson"),
        "questions" => ("設問一覧", "Questions"),
        "answer" => ("スライドの回答", "Slide answer"),
        "terms" => ("関連用語", "Related terms"),
        _ => unreachable!(),
    };
    if locale == Locale::JAPANESE {
        ja
    } else {
        en
    }
}

struct Lesson {
    answers: Vec<SharedString>,
    lecture: SharedString,
    terms: Vec<(usize, SharedString)>,
}

impl Lesson {
    fn new(
        book: &Book,
        deck: &Deck,
        section: &Section,
        origin: Option<(usize, usize)>,
        locale: Locale,
    ) -> Self {
        let bindings = book.answers.get(&section.id).map_or(&[][..], Vec::as_slice);
        let bindings = match origin {
            Some((page, item))
                if book
                    .data
                    .for_item(&deck.slides[page], &deck.slides[page].items[item])
                    .iter()
                    .any(|s| s.id == section.id) =>
            {
                bindings
                    .iter()
                    .find(|&&binding| binding == (page, item))
                    .map_or(&[][..], std::slice::from_ref)
            }
            _ => bindings,
        };
        let mut seen = HashSet::new();
        let answers: Vec<SharedString> = bindings
            .iter()
            .map(|&(page, item)| deck.slides[page].items[item].text.as_str())
            .filter(|answer| seen.insert(*answer))
            .map(|answer| answer.to_owned().into())
            .collect();
        // Match against visible authored content only. Excerpts, translation,
        // notes and definitions cannot introduce a match into the lesson.
        let text = [&section.title, &section.lecture, &section.figure]
            .into_iter()
            .map(String::as_str)
            .chain(answers.iter().map(SharedString::as_ref))
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        let terms = book
            .data
            .terms
            .iter()
            .enumerate()
            .filter_map(|(i, term)| {
                std::iter::once(&term.term)
                    .chain(&term.aliases)
                    .find(|name| mentions(&text, &name.to_lowercase()))
                    .map(|name| (i, name.clone().into()))
            })
            .collect();
        Self {
            answers,
            lecture: if section.lecture.trim().is_empty() {
                locale.text("slides-evidence-absent").into()
            } else {
                section.lecture.clone().into()
            },
            terms,
        }
    }
}

fn mentions(text: &str, name: &str) -> bool {
    !name.is_empty()
        && text.match_indices(name).any(|(i, _)| {
            !name.is_ascii()
                || (!text
                    .as_bytes()
                    .get(i.wrapping_sub(1))
                    .is_some_and(u8::is_ascii_alphanumeric)
                    && !text
                        .as_bytes()
                        .get(i + name.len())
                        .is_some_and(u8::is_ascii_alphanumeric))
        })
}

// Materialize only the chosen section and tab. SharedString clones in GPUI
// are cheap even for a many-page transcript. Never infer one field from another.
struct Article {
    title: SharedString,
    locator: SharedString,
    url: SharedString,
    blocks: Vec<(SharedString, SharedString)>,
}

impl Article {
    fn new(data: &Evidence, s: &Section, tab: Tab, locale: Locale) -> Self {
        let src = &s.source;
        let missing = locale.text("slides-evidence-absent");
        let restricted = locale.text("slides-evidence-restricted");
        let page = src.page.map_or_else(
            || locale.text("slides-evidence-no-page").to_owned(),
            |page| format!("p. {page}"),
        );
        let mut article = Self {
            title: format!("{}  ·  {}", s.chapter, s.title).into(),
            locator: format!("{page}  ·  {}\n{}", src.title, src.location).into(),
            url: src.url.clone().into(),
            blocks: Vec::new(),
        };
        let mut field = |label: &'static str, text: &str, excerpt: bool| {
            let value = if excerpt && !s.permits_excerpts() {
                restricted.into()
            } else if text.trim().is_empty() {
                missing.into()
            } else {
                SharedString::from(text.to_owned())
            };
            article.blocks.push((locale.text(label).into(), value));
        };
        match tab {
            Tab::Lesson | Tab::Figure => {
                field("slides-evidence-caption", &s.figure, false);
                if let Some(figure) = data.figure(&s.id) {
                    field("slides-evidence-image-rights", &figure.rights, false);
                }
            }
            Tab::Original => {
                field("slides-evidence-original", &src.original, true);
                field("slides-evidence-quote", &src.quote, true);
            }
            Tab::Translation => field("slides-evidence-faithful", &s.translation, true),
            Tab::Explanation => {
                field("slides-evidence-explanation", &s.lecture, false);
                field("slides-evidence-notes", &s.notes, true);
            }
            Tab::Glossary => {
                if data.terms.is_empty() {
                    field("slides-evidence-glossary", "", false);
                }
                for t in &data.terms {
                    let name = if t.aliases.is_empty() {
                        t.term.clone()
                    } else {
                        format!("{}  ·  {}", t.term, t.aliases.join(" / "))
                    };
                    article
                        .blocks
                        .push((name.into(), t.definition.clone().into()));
                }
            }
        }
        article.blocks.push((
            locale.text("slides-evidence-rights").into(),
            src.rights.clone().into(),
        ));
        article
    }
}

enum PdfPreview {
    Loading { _task: Task<()> },
    Ready(Arc<gpui_pdf::Document>, Arc<RenderImage>),
    Unavailable,
}

pub(super) struct Popup {
    pub(super) focus: FocusHandle,
    previous: Option<FocusHandle>,
    field_scroll: Option<Point<Pixels>>,
    origin: Option<(usize, usize)>,
    // For an answer, follow author order. The directory follows study order.
    ids: Vec<String>,
    current: usize,
    position: SharedString,
    tab: Tab,
    article: Article,
    lesson: Option<Lesson>,
    scroll: ScrollHandle,
    directory: Option<usize>,
    directory_scroll: ScrollHandle,
    zoom: usize,
    pdf: Option<PdfPreview>,
}

impl Popup {
    fn source_position(current: usize, total: usize) -> SharedString {
        format!("{} / {total}", current + 1).into()
    }

    pub(super) fn pinned_evidence(&self, page: usize, slide: &fuzukue_reading::deck::Slide, book: &Book) -> Option<(usize, &str)> {
        let (origin, index) = self.origin?;
        if page != origin || self.directory.is_some() {
            return None;
        }
        let item = slide.items.get(index)?;
        book.data.for_item(slide, item).iter()
            .any(|s| s.id == self.id()).then_some((index, self.id()))
    }

    fn id(&self) -> &str {
        &self.ids[self.current]
    }

    fn clear_pdf(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(PdfPreview::Ready(_, image)) = self.pdf.take() {
            cx.drop_image(image, window);
        }
        self.zoom = 0;
    }

    fn set_article(&mut self, book: &Book, deck: &Deck, tab: Tab, locale: Locale) {
        let section = book
            .data
            .section(self.id())
            .expect("validated evidence section");
        self.tab = tab;
        self.article = Article::new(&book.data, section, tab, locale);
        self.lesson =
            (tab == Tab::Lesson).then(|| Lesson::new(book, deck, section, self.origin, locale));
    }

    fn select(&mut self, source: usize, window: &mut Window, cx: &mut App) {
        self.clear_pdf(Some(window), cx);
        self.scroll.set_offset(Default::default());
        self.current = source;
        self.position = Self::source_position(source, self.ids.len());
    }
}

impl Workspace {
    pub(crate) fn pair_pdf(&mut self, pdf: &Entity<gpui_pdf::PdfView>) {
        self.paired_pdf = Some(pdf.downgrade());
    }

    pub(super) fn release_evidence(&mut self, cx: &mut App) {
        if let Some(book) = &mut self.model.book {
            for (_, frame) in book.figures.drain() {
                cx.drop_image(frame, None);
            }
        }
        if let Some(popup) = &mut self.popup {
            popup.clear_pdf(None, cx);
        }
    }

    fn open_evidence(&mut self, item: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.drag.is_some() || self.mode() == Mode::Present {
            return;
        }
        let Some(book) = &self.model.book else { return };
        if window.has_marked_text(cx)
            || self
                .field
                .as_ref()
                .is_some_and(|(_, input)| crate::composing(input, window, cx))
        {
            self.notice = Some(self.label("ime").into());
            cx.notify();
            return;
        }
        let slide = self.model.slide();
        let mut origin = item.map(|item| (self.model.page, item));
        let (ids, current) = if let Some(n) = item {
            let Some(obj) = slide.items.get(n) else {
                return;
            };
            let sections = book.data.for_item(slide, obj);
            (
                sections
                    .into_iter()
                    .map(|s| s.id.clone())
                    .collect::<Vec<_>>(),
                0,
            )
        } else {
            let sections = book.data.sections();
            let first = self
                .model
                .selected
                .first()
                .copied()
                .filter(|&item| {
                    book.links[self.model.page]
                        .iter()
                        .any(|link| link.item == item)
                })
                .or_else(|| Some(book.links[self.model.page].first()?.item));
            origin = first.map(|item| (self.model.page, item));
            let initial = first
                .and_then(|item| {
                    book.data
                        .for_item(slide, &slide.items[item])
                        .first()
                        .map(|s| s.id.as_str())
                })
                .or_else(|| self.current_section());
            let current = sections
                .iter()
                .position(|s| Some(s.id.as_str()) == initial)
                .unwrap_or(0);
            (sections.iter().map(|s| s.id.clone()).collect(), current)
        };
        let Some(section) = ids.get(current).and_then(|id| book.data.section(id)) else {
            return;
        };
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        let field_scroll = self
            .field
            .as_ref()
            .map(|(_, input)| input.read(cx).scroll_offset());
        focus.focus(window, cx);
        self.popup = Some(Popup {
            focus,
            previous,
            field_scroll,
            origin,
            position: Popup::source_position(current, ids.len()),
            ids,
            current,
            tab: Tab::Lesson,
            article: Article::new(&book.data, section, Tab::Lesson, self.locale),
            lesson: Some(Lesson::new(
                book,
                self.model.deck(),
                section,
                origin,
                self.locale,
            )),
            scroll: ScrollHandle::new(),
            directory: None,
            directory_scroll: ScrollHandle::new(),
            zoom: 0,
            pdf: None,
        });
        if self.notice.as_deref() == Some(self.label("ime")) {
            self.notice = None;
        }
        cx.notify();
    }

    fn close_evidence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut popup) = self.popup.take() {
            popup.clear_pdf(Some(window), cx);
            if let Some(previous) = popup.previous {
                previous.focus(window, cx);
            } else {
                self.restore_focus(window, cx);
            }
            if let (Some((_, input)), Some(offset)) = (&self.field, popup.field_scroll) {
                input.update(cx, |i, cx| i.set_scroll_offset(offset, cx));
            }
            cx.notify();
        }
    }

    fn show_evidence(
        &mut self,
        source: usize,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(p), Some(book)) = (&mut self.popup, &self.model.book) else {
            return;
        };
        if source >= p.ids.len() || (p.current == source && p.tab == tab) {
            return;
        }
        p.select(source, window, cx);
        p.set_article(book, self.model.deck(), tab, self.locale);
        cx.notify();
    }

    fn toggle_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(p), Some(book)) = (&mut self.popup, &self.model.book) else {
            return;
        };
        p.directory = if p.directory.is_some() {
            None
        } else {
            let index = book
                .data
                .sections()
                .iter()
                .position(|section| section.id == p.id())
                .unwrap_or(0);
            p.directory_scroll.scroll_to_item(index);
            Some(index)
        };
        p.focus.focus(window, cx);
        cx.notify();
    }

    fn choose_question(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(p), Some(book)) = (&mut self.popup, &self.model.book) else {
            return;
        };
        let sections = book.data.sections();
        let Some(section) = sections.get(index) else {
            return;
        };
        p.directory = None;
        p.focus.focus(window, cx);
        let source = p
            .ids
            .iter()
            .position(|id| id == &section.id)
            .unwrap_or_else(|| {
                p.ids = sections.iter().map(|s| s.id.clone()).collect();
                index
            });
        p.select(source, window, cx);
        p.set_article(book, self.model.deck(), Tab::Lesson, self.locale);
        cx.notify();
    }

    fn show_term(&mut self, term: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.popup else { return };
        self.show_evidence(p.current, Tab::Glossary, window, cx);
        let p = self.popup.as_ref().unwrap();
        p.focus.focus(window, cx);
        // The title and source locator precede the glossary entries.
        p.scroll.scroll_to_top_of_item(term + 2);
        cx.notify();
    }

    // Only use the parsed, unlocked document already held by the normal PDF
    // pairing. A preview neither navigates that viewer nor resolves a path.
    fn paired_page(&self, cx: &App) -> Option<(Arc<gpui_pdf::Document>, usize)> {
        let p = self.popup.as_ref()?;
        let section = self.model.book.as_ref()?.data.section(p.id())?;
        let page = section.source.page?.checked_sub(1)? as usize;
        let pdf = self.paired_pdf.as_ref()?.upgrade()?;
        let pdf = pdf.read(cx);
        if pdf.is_locked() || pdf.load_error().is_some() || page >= pdf.page_count() {
            return None;
        }
        Some((pdf.loaded_document()?, page))
    }

    fn toggle_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.paired_page(cx);
        let Some(p) = &mut self.popup else { return };
        p.scroll.set_offset(Default::default());
        p.zoom = 0;
        if p.pdf.is_some() {
            p.clear_pdf(Some(window), cx);
        } else if let Some((doc, page)) = page {
            p.pdf = Some(PdfPreview::Loading {
                _task: cx.spawn(async move |workspace, cx| {
                    let preview = cx
                        .background_executor()
                        .spawn(async move {
                            let frame =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    gpui_pdf::render_page(&doc, page, 2.).ok()
                                }))
                                .ok()
                                .flatten();
                            frame.map(|image| PdfPreview::Ready(doc, image))
                        })
                        .await;
                    let _ = workspace.update(cx, |this, cx| {
                        if let Some(p) = &mut this.popup {
                            p.pdf = Some(preview.unwrap_or(PdfPreview::Unavailable));
                            cx.notify();
                        }
                    });
                }),
            });
        }
        cx.notify();
    }

    pub(super) fn evidence_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.popup else { return };
        cx.stop_propagation();
        let key = &e.keystroke;
        if key.key == "escape" {
            self.close_evidence(window, cx);
            return;
        }
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return;
        }
        if key.key == "tab" {
            if key.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            if !p.focus.contains_focused(window, cx) {
                p.focus.focus(window, cx);
            }
            return;
        }
        if let Some(index) = p.directory {
            let last = self.model.book.as_ref().unwrap().data.sections().len() - 1;
            let target = match key.key.as_str() {
                "up" => index.saturating_sub(1),
                "down" => (index + 1).min(last),
                "home" => 0,
                "end" => last,
                "enter" if p.focus.is_focused(window) => {
                    self.choose_question(index, window, cx);
                    return;
                }
                _ => return,
            };
            let p = self.popup.as_mut().unwrap();
            p.directory = Some(target);
            p.focus.focus(window, cx);
            p.directory_scroll.scroll_to_item(target);
            cx.notify();
            return;
        }
        let mut offset = p.scroll.offset();
        let step = p.scroll.bounds().size.height * 0.85;
        match key.key.as_str() {
            "up" => offset.y += px(40.),
            "down" => offset.y -= px(40.),
            "left" => offset.x += px(48.),
            "right" => offset.x -= px(48.),
            "pageup" => offset.y += step,
            "pagedown" => offset.y -= step,
            "home" => offset.y = px(0.),
            "end" => offset.y = -p.scroll.max_offset().y,
            _ => return,
        }
        p.scroll.set_offset(offset);
        cx.notify();
    }
}
