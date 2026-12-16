//! The study reader is a projection of the current document, never an editor
//! for its JSON. Only the reading position and private section memos persist.
use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui_kit::{
    base::{Selectable as _, StyledExt as _},
    component::{
        button::ButtonVariants as _,
        input::{InputEvent, Textarea, TextareaState},
        tooltip::Tooltip,
        ActiveTheme as _,
    },
    div,
    prelude::*,
    px, relative, Context, Div, Entity, Focusable as _, HighlightStyle, InteractiveText, ScrollHandle,
    SharedString, StyledText, Window,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::Viewer;
use crate::{
    preferences,
    sizes::touch_button,
    study_reader::{self, Section, Study, Term},
};

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
enum Tab {
    #[default]
    Lecture,
    Translation,
    Notes,
}

impl Tab {
    fn text(self, section: &Section) -> Option<&str> {
        match self {
            Self::Lecture => Some(section.lecture.as_str()),
            Self::Translation => section.translation.as_deref(),
            Self::Notes => section.notes.as_deref(),
        }
        .filter(|s| !s.trim().is_empty())
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Debug)]
enum Side {
    Original,
    #[default]
    Commentary,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Progress {
    section: String,
    tab: Tab,
    active: Side,
    original: usize,
    commentary: usize,
    independent: bool,
    memos: HashMap<String, String>,
}

fn settings_path(directory: &Path, host: &str, document: &str) -> PathBuf {
    let key = Sha256::digest(format!("{host}\0{document}").as_bytes());
    directory.join("study-reader").join(format!("{key:x}.json"))
}

struct Glossary {
    names: HashMap<char, Vec<(String, usize)>>,
}

struct Paragraph {
    text: SharedString,
    marks: Rc<Vec<(Range<usize>, usize)>>,
}

impl Glossary {
    fn new(terms: &[Term]) -> Self {
        let mut names = HashMap::<char, Vec<(String, usize)>>::new();
        for (index, term) in terms.iter().enumerate() {
            for name in std::iter::once(&term.term).chain(&term.aliases) {
                if let Some(first) = name.chars().next() {
                    names.entry(first).or_default().push((name.clone(), index));
                }
            }
        }
        for group in names.values_mut() {
            group.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        }
        Self { names }
    }

    fn paragraphs(&self, source: &str) -> Vec<Paragraph> {
        source
            .replace("\r\n", "\n")
            .split("\n\n")
            .filter(|p| !p.trim().is_empty())
            .map(|p| {
                let mut text = String::new();
                let mut marks = Vec::new();
                let mut rest = p;
                while let Some(first) = rest.chars().next() {
                    let hit = self
                        .names
                        .get(&first)
                        .and_then(|group| group.iter().find(|(name, _)| rest.starts_with(name)));
                    if let Some((name, index)) = hit {
                        let begin = text.len();
                        text.push_str(name);
                        text.push('?');
                        marks.push((begin..text.len(), *index));
                        rest = &rest[name.len()..];
                    } else {
                        text.push(first);
                        rest = &rest[first.len_utf8()..];
                    }
                }
                Paragraph { text: text.into(), marks: Rc::new(marks) }
            })
            .collect()
    }
}

#[derive(Default)]
struct TextPane {
    paragraphs: Vec<Paragraph>,
    scroll: ScrollHandle,
}

pub(super) struct State {
    study: Study,
    glossary: Glossary,
    section: usize,
    progress: Progress,
    path: Option<PathBuf>,
    error: Option<&'static str>,
    original: TextPane,
    commentary: TextPane,
    contents: bool,
    swapped: bool,
    split: usize,
    size: usize,
    definition: Option<usize>,
    memo: Option<Entity<TextareaState>>,
}

impl State {
    pub(super) fn open(
        path: &Path,
        source: &str,
        file: Option<&crate::document_content::DocumentFile>,
    ) -> Option<Self> {
        if !path.file_name()?.to_str()?.ends_with(".study.md") {
            return None;
        }
        let study = study_reader::parse(source).ok()?;
        let path =
            file.map(|file| settings_path(&crate::client_state_dir(), &file.locator.toryo_id, &file.id));
        Some(Self::new(study, path))
    }

    fn new(study: Study, path: Option<PathBuf>) -> Self {
        let mut error = None;
        let mut progress: Progress = path
            .as_ref()
            .and_then(|path| {
                let saved = preferences::load(path);
                if saved.is_none() && path.try_exists().unwrap_or(true) {
                    error = Some("fuzukue-client-document-preferences-read-error");
                }
                saved
            })
            .unwrap_or_default();
        let section = study.sections.iter().position(|s| s.id == progress.section).unwrap_or_else(|| {
            progress.original = 0;
            progress.commentary = 0;
            progress.tab = Tab::Lecture;
            0
        });
        let mut state = Self {
            glossary: Glossary::new(&study.terms),
            study,
            path,
            progress,
            section,
            error,
            original: TextPane::default(),
            commentary: TextPane::default(),
            contents: false,
            swapped: false,
            size: 0,
            split: 0,
            definition: None,
            memo: None,
        };
        state.load_section();
        state
    }

    fn current(&self) -> &Section {
        &self.study.sections[self.section]
    }

    #[cfg(any(test, all(target_os = "linux", feature = "headless-shot")))]
    pub(super) fn panes_ready(&self, wide: bool) -> bool {
        let left = self.original.scroll.bounds();
        let right = self.commentary.scroll.bounds();
        left.size.width > px(0.)
            && right.size.width > px(0.)
            && left.size.height > px(0.)
            && right.size.height > px(0.)
            && if wide { left.right() <= right.left() } else { left.bottom() <= right.top() }
    }

    fn load_section(&mut self) {
        let section = &self.study.sections[self.section];
        self.progress.section.clone_from(&section.id);
        if self.progress.tab.text(section).is_none() {
            self.progress.tab = Tab::Lecture;
        }
        self.original.paragraphs =
            self.glossary.paragraphs(section.source.original.as_deref().unwrap_or_default());
        self.commentary.paragraphs = self.glossary.paragraphs(self.progress.tab.text(section).unwrap());
        self.definition = None;
        self.memo = None;
        self.align(true);
    }

    fn select(&mut self, index: usize) {
        self.contents = false;
        if index != self.section {
            self.section = index;
            self.progress.original = 0;
            self.progress.commentary = 0;
            self.progress.tab = Tab::Lecture;
            self.load_section();
        }
    }

    fn switch_tab(&mut self, tab: Tab) {
        if let Some(text) = tab.text(self.current()) {
            self.commentary.paragraphs = self.glossary.paragraphs(text);
            self.progress.tab = tab;
            self.definition = None;
            self.align(true);
        }
    }

    fn navigate(&mut self, side: Side, index: usize) {
        self.progress.active = side;
        match side {
            Side::Original => self.progress.original = index,
            Side::Commentary => self.progress.commentary = index,
        }
        self.align(false);
    }

    fn align(&mut self, restore: bool) {
        let p = &mut self.progress;
        if !p.independent {
            match p.active {
                Side::Original => p.commentary = p.original,
                Side::Commentary => p.original = p.commentary,
            }
        }
        for (side, pane, index) in [
            (Side::Original, &self.original, &mut p.original),
            (Side::Commentary, &self.commentary, &mut p.commentary),
        ] {
            *index = (*index).min(pane.paragraphs.len().saturating_sub(1));
            if restore || (!p.independent && side != p.active) {
                pane.scroll.scroll_to_item(*index);
            }
        }
    }

    fn persist(&mut self) {
        // Never replace unreadable preferences, which may contain local notes.
        if self.error == Some("fuzukue-client-document-preferences-read-error") {
            return;
        }
        if let Some(path) = &self.path {
            self.error = preferences::save(path, &self.progress)
                .err()
                .map(|_| "fuzukue-client-document-preferences-error");
        }
    }
}

impl Viewer {
    pub(super) fn refresh_study(&mut self) {
        self.study = State::open(&self.path, &self.document.source, self.remote.as_ref().map(|r| &r.file));
    }

    fn change_study(&mut self, cx: &mut Context<Self>, action: impl FnOnce(&mut State)) {
        if let Some(state) = &mut self.study {
            action(state);
            state.persist();
            cx.notify();
        }
    }

    fn toggle_study_memo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = &mut self.study else { return };
        if state.memo.take().is_none() {
            let value = state.progress.memos.get(&state.current().id).cloned().unwrap_or_default();
            let input = cx.new(|cx| {
                let mut input = TextareaState::new(window, cx);
                input.set_value(value, window, cx);
                input
            });
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && this.study.as_ref().and_then(|s| s.memo.as_ref()) == Some(&input)
                {
                    let text = input.read(cx).value().to_string();
                    this.change_study(cx, |s| {
                        s.progress.memos.insert(s.progress.section.clone(), text);
                    });
                }
            })
            .detach();
            input.focus_handle(cx).focus(window, cx);
            state.memo = Some(input);
        }
        cx.notify();
    }

    pub(super) fn study_reader(&self, state: &State, wide: bool, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let locale = self.locale();
        let section = state.current();
        let source = &section.source;
        let split = [50, 60, 40][state.split];
        let tools = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                touch_button("study-contents")
                    .label(locale.text("editor-reader-contents"))
                    .outline()
                    .selected(state.contents)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) = &mut this.study {
                            s.contents = !s.contents;
                            cx.notify();
                        }
                    })),
            )
            .child(
                touch_button("study-sync")
                    .label(locale.text("editor-study-sync"))
                    .outline()
                    .selected(!state.progress.independent)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change_study(cx, |s| {
                            s.progress.independent = !s.progress.independent;
                            if !s.progress.independent {
                                s.align(false);
                            }
                        })
                    })),
            )
            .child(
                touch_button("study-swap")
                    .label("⇄")
                    .ghost()
                    .tooltip(locale.text("editor-swap-sides"))
                    .accessibility_label(locale.text("editor-swap-sides"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) = &mut this.study {
                            s.swapped = !s.swapped;
                            cx.notify();
                        }
                    })),
            )
            .child(
                touch_button("study-split")
                    .label(format!("{split}/{}", 100 - split))
                    .ghost()
                    .tooltip(locale.text("editor-study-split"))
                    .accessibility_label(locale.text("editor-study-split"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) = &mut this.study {
                            s.split = (s.split + 1) % 3;
                            cx.notify();
                        }
                    })),
            )
            .child(
                touch_button("study-size")
                    .label(["A", "A+", "A++"][state.size])
                    .ghost()
                    .tooltip(locale.text("editor-reader-text-size"))
                    .accessibility_label(locale.text("editor-reader-text-size"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) = &mut this.study {
                            s.size = (s.size + 1) % 3;
                            s.align(true);
                            cx.notify();
                        }
                    })),
            )
            .child(
                touch_button("study-memo")
                    .label(locale.text("editor-study-memo"))
                    .outline()
                    .selected(state.memo.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_study_memo(window, cx))),
            );
        let mut info = div()
            .id("study-info")
            .max_h(px(140.))
            .overflow_y_scroll()
            .child(
                div()
                    .font_semibold()
                    .child(format!("{}   ·   {}   {}", state.study.title, section.chapter, section.title)),
            )
            .child(
                div()
                    .text_sm()
                    .child(format!("{}   ·   {}", source.title, source.location))
                    .when_some(section.figure.clone(), |row, figure| row.child(format!("   ·   {figure}"))),
            );
        // The v1 parser requires HTTP(S), a host and no credentials. Always
        // hand the platform the canonical URL rather than the supplied bytes.
        if let Some(url) = source.url.as_deref().and_then(|url| url::Url::parse(url).ok()) {
            info = info.child(
                div()
                    .id("study-url")
                    .text_sm()
                    .text_color(theme.primary)
                    .cursor_pointer()
                    .child(format!("↗ {}", url.as_str()))
                    .on_click(move |_, _, cx| cx.open_url(url.as_str())),
            );
        }
        info = info.child(div().text_sm().text_color(theme.muted_foreground).child(format!(
            "{} · {}",
            locale.text("editor-study-rights"),
            source.rights
        )));

        let mut reader = div()
            .id("study-reader")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(tools)
                    .child(info),
            )
            .when_some(state.error, |root, error| root.child(div().px_3().child(locale.text(error))));
        if state.contents {
            reader = reader.child(
                div()
                    .id("study-chapters")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .bg(theme.muted)
                    .p_2()
                    .children(state.study.sections.iter().enumerate().map(|(i, section)| {
                        div().child(
                            touch_button(("study-section", i))
                                .ghost()
                                .label(format!("{}   {}", section.chapter, section.title))
                                .selected(i == state.section)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.change_study(cx, |s| s.select(i))),
                                ),
                        )
                    }))
                    .when(!state.study.related.is_empty(), |panel| {
                        panel.child(div().font_semibold().p_2().child(locale.text("editor-study-related")))
                    })
                    .children(state.study.related.iter().enumerate().map(|(i, link)| {
                        let path = link.path.clone();
                        div().child(
                            touch_button(("study-related", i)).label(link.title.clone()).ghost().on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.open_reader_target(&path, 0, window, cx)
                                }),
                            ),
                        )
                    })),
            );
        }
        if let Some(index) = state.definition {
            let term = &state.study.terms[index];
            reader = reader.child(
                div()
                    .flex()
                    .items_center()
                    .bg(theme.muted)
                    .px_3()
                    .child(
                        div()
                            .id("study-definition")
                            .flex_1()
                            .min_w_0()
                            .max_h(px(108.))
                            .overflow_y_scroll()
                            .child(div().font_semibold().child(term.term.clone()))
                            .child(term.definition.clone()),
                    )
                    .child(
                        touch_button("study-dismiss")
                            .label("×")
                            .ghost()
                            .accessibility_label(locale.text("editor-reader-hide"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(s) = &mut this.study {
                                    s.definition = None;
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        if let Some(input) = &state.memo {
            reader = reader.child(
                div()
                    .h(px(104.))
                    .flex_none()
                    .p_2()
                    .child(Textarea::new(input).h_full().aria_label(locale.text("editor-study-memo"))),
            );
        }
        let mut panes = div().flex().flex_1().min_h_0().min_w_0().when(!wide, |panes| panes.flex_col());
        let mut sides = [Side::Original, Side::Commentary];
        if state.swapped {
            sides.reverse();
        }
        for (side, weight) in sides.into_iter().zip([split, 100 - split]) {
            panes = panes.child(self.study_pane(state, side, cx).flex_1().flex_grow(weight as f32));
        }
        reader.child(panes)
    }

    fn study_pane(&self, state: &State, side: Side, cx: &Context<Self>) -> Div {
        let locale = self.locale();
        let theme = cx.theme();
        let header = div().flex().flex_wrap().flex_none().items_center().min_h(px(44.)).px_2();
        let (id, pane, selected, header) = match side {
            Side::Original => (
                "study-original",
                &state.original,
                state.progress.original,
                header.child(div().px_2().font_semibold().child(locale.text("editor-original"))),
            ),
            Side::Commentary => {
                let tabs = [
                    (Tab::Lecture, "editor-study-lecture"),
                    (Tab::Translation, "editor-study-translation"),
                    (Tab::Notes, "editor-study-notes"),
                ];
                (
                    "study-commentary",
                    &state.commentary,
                    state.progress.commentary,
                    header.children(
                        tabs.into_iter().filter(|(tab, _)| tab.text(state.current()).is_some()).map(
                            |(tab, label)| {
                                touch_button(label)
                                    .label(locale.text(label))
                                    .ghost()
                                    .selected(state.progress.tab == tab)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.change_study(cx, |s| s.switch_tab(tab))
                                    }))
                            },
                        ),
                    ),
                )
            }
        };
        let body = div()
            .id(id)
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .track_scroll(&pane.scroll)
            .p_2()
            .text_size(px([16., 19., 22.][state.size]))
            .line_height(relative(1.6))
            .when(pane.paragraphs.is_empty(), |body| {
                body.child(
                    div()
                        .p_2()
                        .text_color(theme.muted_foreground)
                        .child(locale.text("editor-study-no-original")),
                )
            })
            .children(pane.paragraphs.iter().enumerate().map(|(index, paragraph)| {
                div()
                    .id(format!("{id}-{index}"))
                    .px_3()
                    .py_2()
                    .mb_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.muted))
                    .when(index == selected, |row| {
                        row.bg(theme.primary.opacity(0.09)).border_l_2().border_color(theme.primary)
                    })
                    .child(self.study_text(paragraph, format!("{id}-text-{index}"), cx))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.change_study(cx, |s| s.navigate(side, index))),
                    )
            }));
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .border_1()
            .border_color(theme.border)
            .child(header)
            .child(body)
    }

    fn study_text(&self, paragraph: &Paragraph, id: String, cx: &Context<Self>) -> gpui_kit::AnyElement {
        if paragraph.marks.is_empty() {
            return paragraph.text.clone().into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let text = StyledText::new(paragraph.text.clone()).with_highlights(paragraph.marks.iter().map(
            |(range, _)| {
                (range.end - 1..range.end, HighlightStyle { color: Some(muted), ..Default::default() })
            },
        ));
        let marks = paragraph.marks.clone();
        let viewer = cx.weak_entity();
        let tooltip_viewer = viewer.clone();
        let tooltip_marks = marks.clone();
        InteractiveText::new(id, text)
            .tooltip(move |offset, window, cx| {
                let (_, index) = tooltip_marks.iter().find(|(range, _)| range.contains(&offset))?;
                let view = tooltip_viewer.upgrade()?;
                let term = view.read(cx).study.as_ref()?.study.terms.get(*index)?;
                Some(Tooltip::new(term.definition.clone()).max_w(px(320.)).build(window, cx))
            })
            .on_click(marks.iter().map(|(range, _)| range.clone()).collect(), move |hit, _, cx| {
                let _ = viewer.update(cx, |this, cx| {
                    if let Some(state) = &mut this.study {
                        state.definition = Some(marks[hit].1);
                        cx.notify();
                    }
                });
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_content::{Content, DocumentFile};
    use fuzukue_server_protocol::{DocumentLocator, DocumentSnapshot};

    const FIXTURE: &str = include_str!("../../../../../docs/examples/garden.study.md");

    #[test]
    fn study_reader_only_projects_matching_open_source() {
        let mut viewer = Viewer::from_source("unavailable.study.md".into(), px(0.), FIXTURE.into());
        assert!(viewer.study.is_some());
        assert!(!viewer.reading_only());
        assert_eq!(viewer.document.source, FIXTURE);
        viewer.update_document("ordinary markdown".into());
        assert!(viewer.study.is_none());
        viewer.update_document(FIXTURE.replace("https://example.org/", "file:///example"));
        assert!(viewer.study.is_none());
        viewer.update_document(FIXTURE.into());
        assert!(viewer.study.is_some());
        assert!(Viewer::from_source("ordinary.md".into(), px(0.), FIXTURE.into()).study.is_none());
    }

    #[test]
    fn study_reader_marks_repeated_terms_and_aliases_at_utf8_boundaries() {
        let terms = [Term {
            term: "霧".into(),
            definition: "mist".into(),
            aliases: vec!["霧雨".into(), "mist".into()],
        }];
        let paragraphs = Glossary::new(&terms).paragraphs("朝の霧雨と霧 mist mist\r\n\r\n霧");
        assert_eq!(paragraphs.len(), 2);
        let first = &paragraphs[0];
        assert_eq!(&*first.text, "朝の霧雨?と霧? mist? mist?");
        assert_eq!(
            first.marks.iter().map(|(r, _)| &first.text[r.clone()]).collect::<Vec<_>>(),
            ["霧雨?", "霧?", "mist?", "mist?"]
        );
        assert_eq!(paragraphs[1].marks.len(), 1);
        assert!(Glossary::new(&[]).paragraphs("text")[0].marks.is_empty());
    }

    #[test]
    fn study_reader_sync_and_tab_availability() {
        let mut state = State::new(study_reader::parse(FIXTURE).unwrap(), None);
        state.navigate(Side::Original, 1);
        assert_eq!(state.progress.commentary, 1);
        state.switch_tab(Tab::Notes);
        assert_eq!((state.progress.original, state.progress.commentary), (1, 0));
        state.switch_tab(Tab::Translation);
        assert_eq!(state.progress.commentary, 1);
        state.navigate(Side::Commentary, 0);
        assert_eq!(state.progress.original, 0);
        state.progress.independent = true;
        state.navigate(Side::Commentary, 1);
        assert_eq!(state.progress.original, 0);
        state.progress.independent = false;
        state.align(false);
        assert_eq!(state.progress.original, 1);
        state.select(1);
        state.switch_tab(Tab::Translation);
        assert_eq!(state.progress.tab, Tab::Lecture);
        assert_eq!(state.progress.commentary, 0);
        assert!(Tab::Notes.text(state.current()).is_none());
    }

    #[test]
    fn study_reader_preferences_follow_section_ids_and_isolate_documents() {
        let dir = tempfile::tempdir().unwrap();
        let open = |id, study| State::new(study, Some(settings_path(dir.path(), "host", id)));
        let mut state = open("a", study_reader::parse(FIXTURE).unwrap());
        state.switch_tab(Tab::Translation);
        state.navigate(Side::Commentary, 1);
        state.progress.memos.insert("dawn".into(), "sample".into());
        state.persist();
        let mut changed = study_reader::parse(FIXTURE).unwrap();
        changed.sections.reverse();
        let restored = open("a", changed);
        assert_eq!(restored.section, 1);
        assert_eq!(restored.progress.original, 1);
        assert_eq!(restored.progress.tab, Tab::Translation);
        assert_eq!(restored.progress.memos["dawn"], "sample");
        assert!(open("b", study_reader::parse(FIXTURE).unwrap()).progress.memos.is_empty());
    }

    #[test]
    fn study_reader_renders_both_panes_after_remote_content_arrives() {
        let check = |cx: &mut gpui_kit::App| {
            gpui_kit::init(cx);
            for width in [1440., 420.] {
                let file = DocumentFile {
                    id: "fictional-study-test".into(),
                    locator: DocumentLocator {
                        toryo_id: "fixture".into(),
                        root_id: "root".into(),
                        relative_path: "garden.study.md".into(),
                    },
                };
                let (handle, view) = gpui_kit::open_window(
                    gpui_kit::WindowOptions {
                        window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                            Default::default(),
                            gpui_kit::size(px(width), px(900.)),
                        ))),
                        show: false,
                        ..Default::default()
                    },
                    cx,
                    |_, cx| {
                        cx.new(|_| {
                            Viewer::remote(
                                "127.0.0.1:1".parse().unwrap(),
                                file,
                                fuzukue_i18n::Locale::JAPANESE,
                                px(0.),
                            )
                        })
                    },
                )
                .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    view.update(cx, |viewer, cx| {
                        assert!(viewer.study.is_none());
                        viewer.receive_content(
                            Ok(Content::Text(DocumentSnapshot::new(FIXTURE.into()))),
                            window,
                            cx,
                        );
                    });
                    window.draw(cx).clear(cx);
                    let state = view.read(cx).study.as_ref().unwrap();
                    assert!(
                        state.panes_ready(width > 860.),
                        "{width}: {:?} {:?}",
                        state.original.scroll.bounds(),
                        state.commentary.scroll.bounds()
                    );
                    for pane in [&state.original, &state.commentary] {
                        assert!(pane.scroll.bounds().size.width > px(0.));
                        assert!(pane.scroll.bounds_for_item(1).is_some());
                    }
                })
                .unwrap();
            }
        };
        // AppKit's platform must be created on the main thread. The GPUI
        // test platform supports layout in a Rust test worker.
        #[cfg(target_os = "macos")]
        gpui_kit::TestAppContext::single().update(check);
        #[cfg(not(target_os = "macos"))]
        crate::test_app::headless().with_assets(gpui_kit::assets::Assets).run(move |cx| {
            check(cx);
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}
