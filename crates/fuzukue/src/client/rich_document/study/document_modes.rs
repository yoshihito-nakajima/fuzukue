//! One connection per document tab or Files pane. The reader and editor own
//! their own history and input. Only the visible surface changes here.
use super::*;
use crate::files_tab::slide_editor::{self, Mode as Slides, Workspace};

mod pairing;
mod selection_context;
mod view;
use pairing::Pair;

#[cfg(all(target_os = "macos", feature = "study-window-check"))]
mod capture;
#[cfg(all(target_os = "macos", feature = "study-window-check"))]
pub(in crate::rich_document) use capture::capture;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Surface {
    #[default]
    Reader,
    Pdf,
    Material,
    Compare,
    Edit,
    // A request, never a replacement for the origin surface.
    Present,
}

impl From<Slides> for Surface {
    fn from(mode: Slides) -> Self {
        match mode {
            Slides::Read => Self::Material,
            Slides::Edit => Self::Edit,
            Slides::Present => Self::Present,
        }
    }
}

#[derive(Default)]
pub(in crate::rich_document) struct Connection {
    files: Option<(Locale, SocketAddr)>,
    deck: Option<Entity<Workspace>>,
    pdf: Option<Entity<PdfView>>,
    pending_pdf: Option<Vec<u8>>,
    manuscript: Option<String>,
    surface: Surface,
    request: Option<Surface>,
    task: Option<Task<()>>,
    error: Option<String>,
    width: Pixels,
    presenting: bool,
    focus_reader: bool,
    mapped_page: Option<usize>,
}

impl Viewer {
    pub(crate) fn set_chat_below(&mut self, below: bool, cx: &mut Context<Self>) {
        self.chat_below = below;
        if let Some(deck) = &self.modes.deck {
            deck.update(cx, |w, cx| {
                w.chat_below = below;
                cx.notify();
            });
        }
        cx.notify();
    }

    #[cfg(all(target_os = "macos", any(test, feature = "study-window-check")))]
    pub(crate) fn dock_fixture(
        file: DocumentFile, locale: Locale, window: &mut Window, cx: &mut Context<Self>,
    ) -> Self {
        if file.locator.relative_path.ends_with(".study.md") {
            let source = include_str!("../../../../../../tests/fixtures/study-reader/garden-pdf.study.md");
            let mut viewer = Self::from_source(file.locator.relative_path.clone().into(), px(0.), source.into());
            viewer.remote = Self::remote("127.0.0.1:1".parse().unwrap(), file, locale, px(0.)).remote;
            viewer.remote.as_mut().unwrap().revision = Some(format!("{:x}", Sha256::digest(source)));
            return viewer;
        }
        let pages = include_str!("../../../../../../tests/fixtures/study-reader/pages.slides.json");
        let mut viewer = Self::remote("127.0.0.1:1".parse().unwrap(), file, locale, px(0.));
        let bytes = fuzukue_reading::deck_export::pdf(pages).unwrap();
        viewer.remote.as_mut().unwrap().revision = Some(format!("{:x}", Sha256::digest(&bytes)));
        viewer.apply_pair(Pair::Pdf(bytes), window, cx).unwrap();
        viewer.remote.as_mut().unwrap().pdf = viewer.modes.pdf.take();
        viewer
    }

    #[cfg(all(target_os = "macos", feature = "study-window-check"))]
    pub(crate) fn dock_ready(&self, window: &Window, cx: &App) -> bool {
        if let Some(deck) = &self.modes.deck {
            return deck.read(cx).layout_ready();
        }
        self.remote_pdf().is_some_and(|pdf| pdf.read(cx).page_ready(0))
            || self.study.as_ref().is_some_and(|s| s.panes_ready(self.reader_wide(window)))
    }

    #[cfg(all(target_os = "macos",test))]
    pub(crate) fn select_fixture_location(&mut self, cx: &mut Context<Self>) {
        if let Some(pdf) = self.remote_pdf() {
            pdf.update(cx,|p,cx| p.go_to_page(1,cx));
            self.remote.as_mut().unwrap().chat_area = Some((1,gpui_pdf::NormRect{x:0.25,y:0.125,w:0.5,h:0.375}));
        } else {
            assert!(self.return_to_study_section("noon",cx));
        }
    }

    pub(crate) fn for_slides(
        deck: Entity<Workspace>,
        locale: Locale,
        address: SocketAddr,
        pdf: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut viewer = Self::from_source(PathBuf::new(), px(0.), String::new());
        viewer.modes.files = Some((locale, address));
        viewer.modes.pending_pdf = pdf;
        viewer.modes.surface = deck.read(cx).mode().into();
        viewer.attach_deck(deck, cx);
        viewer
    }

    pub(in crate::rich_document) fn is_slide_host(&self) -> bool {
        self.modes.files.is_some()
    }

    pub(in crate::rich_document) fn slide_host_locale(&self) -> Option<Locale> {
        self.modes.files.map(|(locale, _)| locale)
    }

    pub(in crate::rich_document) fn paired_manuscript(&self) -> Option<&str> {
        self.modes.manuscript.as_deref()
    }

    pub(crate) fn deck_protected(&self, cx: &App) -> bool {
        self.modes
            .deck
            .as_ref()
            .is_some_and(|deck| deck.read(cx).protected())
    }

    pub(in crate::rich_document) fn deck_focus(&self, cx: &App) -> Option<FocusHandle> {
        if !matches!(
            self.modes.surface,
            Surface::Edit | Surface::Material | Surface::Compare
        ) || self
            .workspace
            .as_ref()
            .and_then(|w| w.source_input())
            .is_some()
        {
            return None;
        }
        Some(self.modes.deck.as_ref()?.read(cx).tab_focus(cx))
    }

    pub(crate) fn deck_busy(&self, cx: &App) -> bool {
        self.modes
            .deck
            .as_ref()
            .is_some_and(|deck| deck.read(cx).busy() || deck.read(cx).mode() == Slides::Present)
    }

    pub(in crate::rich_document) fn release_document_modes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pdf) = self.modes.pdf.take() {
            pdf.update(cx, |pdf, cx| pdf.release(window, cx));
        }
        self.modes = Connection::default();
    }

    fn address(&self) -> Option<SocketAddr> {
        self.modes
            .files
            .map(|(_, a)| a)
            .or_else(|| self.remote.as_ref().map(|r| r.address))
    }

    fn attach_deck(&mut self, deck: Entity<Workspace>, cx: &mut Context<Self>) {
        debug_assert!(self.modes.deck.is_none());
        if self.chat_below {
            deck.update(cx, |w, _| w.chat_below = true);
        }
        if let Some(pdf) = self.primary_pdf() {
            deck.update(cx, |w, _| w.pair_pdf(pdf));
        }
        cx.observe(&deck, |this, deck, cx| {
            if this.modes.deck.as_ref() != Some(&deck) {
                return;
            }
            if deck.read(cx).mode() != Slides::Present {
                if this.modes.presenting || this.modes.surface != Surface::Reader {
                    this.follow_deck(cx);
                }
                if this.modes.presenting && this.modes.surface == Surface::Reader {
                    this.modes.focus_reader = true;
                }
                this.modes.presenting = false;
            }
            cx.notify();
        })
        .detach();
        if !self.is_slide_host() {
            cx.subscribe(&deck, |this, deck, _: &slide_editor::Exit, cx| {
                if this.modes.deck.as_ref() == Some(&deck) {
                    this.modes.deck = None;
                    this.modes.focus_reader = true;
                    this.modes.surface = Surface::Reader;
                    this.modes.request = None;
                    this.modes.error = None;
                    this.modes.mapped_page = None;
                    cx.notify();
                }
            })
            .detach();
        }
        self.modes.deck = Some(deck);
    }

    fn primary_pdf(&self) -> Option<&Entity<PdfView>> {
        self.remote_pdf().or(self.modes.pdf.as_ref())
    }

    fn follow_deck(&mut self, cx: &mut Context<Self>) {
        let Some(deck) = &self.modes.deck else { return };
        if deck.read(cx).busy() {
            return;
        }
        let section = deck.read(cx).current_section().map(str::to_owned);
        let page = deck.read(cx).pdf_page();
        if let Some(id) = section.filter(|id| self.study_section_id() != Some(id)) {
            self.return_to_study_section(&id, cx);
        }
        if let Some(page) = page.filter(|p| Some(*p) != self.modes.mapped_page) {
            self.go_to_pdf_page(page, cx);
        }
    }

    fn go_to_pdf_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let Some(pdf) = self.primary_pdf().cloned() else {
            return;
        };
        if self.study.as_ref().is_some_and(|s| s.progress.independent) {
            return;
        }
        self.modes.mapped_page = Some(page);
        let mut anchor = pdf.read(cx).reading_position().unwrap_or(ReadingPosition {
            page,
            x: 0.,
            y: 0.,
            zoom: None,
            fit_page: false,
        });
        if anchor.page == page && pdf.read(cx).reading_position().is_some() {
            return;
        }
        anchor.page = page;
        anchor.x = 0.;
        anchor.y = 0.;
        pdf.update(cx, |pdf, cx| pdf.restore_reading_position(anchor, cx));
    }

    pub(super) fn follow_paired_section(&mut self, cx: &mut Context<Self>) {
        if self.paired_manuscript().is_some() {
            if let Some(s) = self.study.as_ref().filter(|s| !s.progress.independent) {
                self.go_to_pdf_page(pdf_anchor(s.current()).0, cx);
            }
        }
    }

    pub(in crate::rich_document) fn document_pdf_event(
        &mut self,
        pdf: &Entity<PdfView>,
        event: &PdfEvent,
        cx: &mut Context<Self>,
    ) {
        if self.primary_pdf() != Some(pdf) {
            return;
        }
        if let Some(remote) = self.remote.as_mut().filter(|r| r.pdf.as_ref() == Some(pdf)) {
            if remote.chat_area.is_some_and(|(page, _)| {
                matches!(event, PdfEvent::SelectionCleared | PdfEvent::LoadFailed | PdfEvent::PageClicked { .. }
                    | PdfEvent::PageTextSelected { .. } | PdfEvent::ViewportClicked)
                    || (matches!(event, PdfEvent::ReadingPositionChanged)
                        && pdf.read(cx).reading_position().is_none_or(|p| p.page != page))
            }) {
                remote.chat_area = None;
                remote.render_pdf_highlights(cx);
            }
        }
        if matches!(event, PdfEvent::LoadFailed | PdfEvent::LockChanged) {
            cx.notify();
        }
        if self.study.as_ref().is_some_and(|s| s.progress.independent) {
            return;
        }
        if let PdfEvent::PageClicked {
            page,
            secondary: false,
            click_count: 1,
            ..
        } = *event
        {
            if let Some(s) = self.study.as_mut().filter(|s| !s.progress.independent) {
                if pdf_anchor(s.current()).0 != page {
                    if let Some(i) = s
                        .study
                        .sections
                        .iter()
                        .position(|section| pdf_anchor(section).0 == page)
                    {
                        s.select(i);
                        s.persist();
                    }
                }
            }
            if let Some(deck) = &self.modes.deck {
                deck.update(cx, |w, cx| w.follow_pdf(page, cx));
            }
            self.modes.mapped_page = Some(page);
            cx.notify();
        }
    }

    pub(in crate::rich_document) fn prepare_document_modes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.modes.surface, Surface::Pdf | Surface::Compare) {
            if let Some(bytes) = self.modes.pending_pdf.take() {
                if let Err(e) = self.apply_pair(Pair::Pdf(bytes), window, cx) {
                    self.mode_error(e, cx);
                }
            }
        }
        if let Some(s) = &mut self.study {
            s.deck_pdf = match self.modes.surface {
                Surface::Reader => None,
                surface => Some(
                    self.modes.pdf.is_none() && matches!(surface, Surface::Pdf | Surface::Compare),
                ),
            };
        }
        if std::mem::take(&mut self.modes.focus_reader) {
            self.focus_reader_mode(window, cx);
        }
    }

    fn focus_reader_mode(&self, window: &mut Window, cx: &mut App) {
        if let Some(s) = &self.study {
            if let Some(focus) = &s.mode_focus {
                focus[s.progress.mode.index()].focus(window, cx);
            }
        }
    }

    pub(super) fn follow_study_click(&self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.modes.surface, Surface::Compare | Surface::Pdf) {
            if let (Some(id), Some(deck)) = (self.study_section_id(), &self.modes.deck) {
                deck.update(cx, |w, cx| w.go_to_section(id, window, cx));
            }
        }
    }

    /// Reopening a Files deck must switch the host surface as well as the editor mode.
    pub(crate) fn edit_open_slides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_surface(Surface::Edit, window, cx);
    }

    fn choose_surface(&mut self, target: Surface, window: &mut Window, cx: &mut Context<Self>) {
        if self.modes.task.is_some() || self.deck_busy(cx) {
            return;
        }
        if self
            .study
            .as_ref()
            .and_then(|s| s.memo.as_ref())
            .is_some_and(|input| crate::composing(input, window, cx))
        {
            self.modes.error = Some(self.locale().text("slides-ime").into());
            cx.notify();
            return;
        }
        self.modes.error = None;
        self.modes.request = None;
        if self.modes.deck.is_none() && !matches!(target, Surface::Pdf | Surface::Reader) {
            self.modes.request = Some(target);
            cx.notify();
            return;
        }
        let previous = self.modes.surface;
        if let Some(deck) = self.modes.deck.clone() {
            let mode = match target {
                Surface::Edit => Slides::Edit,
                Surface::Present => Slides::Present,
                _ => Slides::Read,
            };
            let switched = deck.update(cx, |w, cx| {
                if previous == Surface::Reader {
                    if let Some(id) = self.study_section_id() {
                        w.go_to_section(id, window, cx);
                    }
                }
                if matches!(previous, Surface::Reader | Surface::Pdf) && self.study.is_none() {
                    if let Some(page) = self
                        .primary_pdf()
                        .and_then(|p| p.read(cx).reading_position())
                        .map(|p| p.page)
                    {
                        w.follow_pdf(page, cx);
                    }
                }
                w.set_mode(mode, window, cx)
            });
            if !switched {
                return;
            }
        }
        if target == Surface::Present {
            self.modes.presenting = true;
            cx.notify();
            return;
        }
        self.remember_study_pdf_position(cx);
        if let Some(pane) = &mut self.study_pdf {
            pane.mode = None;
        }
        if let Some(pdf) = self.primary_pdf() {
            if let Some(anchor) = pdf.read(cx).reading_position() {
                pdf.update(cx, |pdf, cx| pdf.restore_reading_position(anchor, cx));
            }
        }
        self.modes.surface = target;
        self.follow_deck(cx);
        if target == Surface::Reader {
            self.focus_reader_mode(window, cx);
        }
        cx.notify();
    }
}
