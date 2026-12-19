use super::*;
use gpui_kit::{ClickEvent, KeyDownEvent, WindowBounds, WindowOptions};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    Read,
    Edit,
    Present,
}

impl Mode {
    pub(super) const ALL: [Self; 3] = [Self::Read, Self::Edit, Self::Present];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Read => "slides-mode-read",
            Self::Edit => "slides-mode-edit",
            Self::Present => "slides-mode-present",
        }
    }

    pub(super) fn without_presentation(self) -> Self {
        match self {
            Self::Present => Self::Read,
            mode => mode,
        }
    }
}

impl Workspace {
    /// A host supplies the strip when embedding and owns the choice of visible pane.
    pub(crate) fn embedded(
        deck: Deck,
        locale: Locale,
        mode: Mode,
        section: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let workspace = Self::embed_loaded(Loaded::new(deck, None)?, locale, mode, section, cx);
        if mode == Mode::Present {
            workspace.update(cx, |workspace, cx| workspace.set_mode(mode, window, cx));
        }
        Ok(workspace)
    }

    // Preserve a local deck's revision and the off-thread image cache.
    pub(crate) fn embed_loaded(
        loaded: Loaded,
        locale: Locale,
        mode: Mode,
        section: Option<&str>,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let mut workspace = Self::new(loaded, locale, cx);
            workspace.embedded = true;
            workspace.focus_on_open = false;
            workspace.mode = mode.without_presentation();
            if let Some(page) = section.and_then(|section| workspace.section_page(section)) {
                workspace.model.page = page;
            }
            workspace
        })
    }

    pub(crate) fn mode(&self) -> Mode {
        if self.presentation.is_some() || self.launch_pending {
            Mode::Present
        } else {
            self.mode
        }
    }

    pub(crate) fn set_mode(
        &mut self,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.busy() {
            return false;
        }
        if self.mode() == mode {
            if mode != Mode::Present {
                self.restore_focus(window, cx);
            }
            return true;
        }
        if self
            .field
            .as_ref()
            .is_some_and(|(_, input)| crate::composing(input, window, cx))
        {
            self.notice = Some(self.label("ime").into());
            cx.notify();
            return false;
        }
        self.drag = None;
        self.notice = None;
        if mode == Mode::Present {
            self.launch_pending = true;
            let origin = window.window_handle();
            let display_id = window.display(cx).map(|display| display.id());
            let bounds = window.window_bounds().get_bounds();
            let workspace = cx.entity();
            cx.defer(move |cx| {
                if !workspace.read(cx).launch_pending {
                    return;
                }
                let options = WindowOptions {
                    #[cfg(all(target_os = "macos", not(test)))]
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    #[cfg(any(not(target_os = "macos"), test))]
                    window_bounds: Some(WindowBounds::Fullscreen(bounds)),
                    titlebar: None,
                    display_id,
                    is_movable: false,
                    is_minimizable: false,
                    ..Default::default()
                };
                let presenting = cx.open_window(options, |window, cx| {
                    #[cfg(all(target_os = "macos", not(test)))]
                    window.toggle_simple_fullscreen();
                    cx.new(|cx| Presentation::new(workspace.clone(), Some(origin), window, cx))
                });
                workspace.update(cx, |this, cx| {
                    this.launch_pending = false;
                    match presenting {
                        Ok(handle) => this.presentation = Some(handle),
                        Err(error) => this.fail(error, cx),
                    }
                    cx.notify();
                });
            });
        } else {
            self.mode = mode;
            self.launch_pending = false;
            if let Some(handle) = self.presentation {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            self.restore_focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn tab_focus(&self, cx: &App) -> FocusHandle {
        use gpui_kit::Focusable as _;
        if let Some(popup) = &self.popup {
            return popup.focus.clone();
        }
        if self.mode() == Mode::Edit {
            if let Some((_, input)) = &self.field {
                return input.read(cx).focus_handle(cx);
            }
        }
        self.focus.clone()
    }

    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(popup) = &self.popup {
            popup.focus.focus(window, cx);
            return;
        }
        if self.mode == Mode::Edit {
            if let Some((_, input)) = &self.field {
                input.update(cx, |input, cx| input.focus(window, cx));
                return;
            }
        }
        self.focus.focus(window, cx);
    }

    fn slide_section(slide: &Slide) -> Option<&str> {
        slide
            .extra
            .get("study")?
            .get("section")?
            .as_str()
            .filter(|id| !id.is_empty())
    }

    pub(crate) fn busy(&self) -> bool {
        self.busy || self.popup.is_some()
    }

    fn source_page(slide: &Slide) -> Option<usize> {
        let page = slide
            .extra
            .get("study")
            .and_then(|s| s.get("page"))
            .or_else(|| slide.extra.get("pdf_page"))
            .and_then(|p| p.as_u64())
            .and_then(|p| usize::try_from(p).ok())
            .or_else(|| {
                // Older raster imports used a stable pN slide ID.
                slide
                    .items
                    .iter()
                    .any(model::background)
                    .then(|| slide.id.strip_prefix('p')?.parse().ok())
                    .flatten()
            })?;
        page.checked_sub(1)
    }

    pub(crate) fn pdf_page(&self) -> Option<usize> {
        Self::source_page(self.model.slide())
    }

    pub(crate) fn follow_pdf(&mut self, page: usize, cx: &mut Context<Self>) {
        if self.mode() != Mode::Read || self.pdf_page() == Some(page) {
            return;
        }
        if let Some(index) = self
            .model
            .deck()
            .slides
            .iter()
            .position(|s| Self::source_page(s) == Some(page))
        {
            self.visit(index, cx);
        }
    }

    pub(crate) fn current_section(&self) -> Option<&str> {
        Self::slide_section(self.model.slide())
    }

    fn section_page(&self, id: &str) -> Option<usize> {
        self.model
            .deck()
            .slides
            .iter()
            .position(|s| Self::slide_section(s) == Some(id))
    }

    /// Keep the current page within a section, or jump to the first matching slide.
    pub(crate) fn go_to_section(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.current_section() == Some(id) {
            return true;
        }
        let Some(page) = self.section_page(id) else {
            return false;
        };
        if self
            .field
            .as_ref()
            .is_some_and(|(_, input)| crate::composing(input, window, cx))
        {
            self.notice = Some(self.label("ime").into());
            cx.notify();
            return false;
        }
        let visited = self.visit(page, cx);
        if visited && self.mode() == Mode::Edit {
            self.restore_focus(window, cx);
        }
        visited
    }

    pub(super) fn visit(&mut self, page: usize, cx: &mut Context<Self>) -> bool {
        if self.busy() || page >= self.model.deck().slides.len() {
            return false;
        }
        if page == self.model.page {
            return true;
        }
        if self.paused.is_none() && (self.field.is_some() || !self.model.selected.is_empty()) {
            self.paused = Some(PausedEdit {
                page: self.model.page,
                selected: std::mem::take(&mut self.model.selected),
                field: self.field.take(),
            });
        }
        self.drag = None;
        self.model.page = page;
        self.model.selected.clear();
        if self.paused.as_ref().is_some_and(|edit| edit.page == page) {
            let edit = self.paused.take().unwrap();
            self.model.selected = edit.selected;
            self.field = edit.field;
        }
        cx.notify();
        true
    }

    pub(super) fn turn(&mut self, delta: isize, cx: &mut Context<Self>) {
        let end = self.model.deck().slides.len() - 1;
        let page = self.model.page.saturating_add_signed(delta).min(end);
        self.visit(page, cx);
    }

    pub(super) fn navigate(
        &mut self,
        e: &KeyDownEvent,
        allow_space: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &e.keystroke;
        let mods = key.modifiers;
        if mods.platform || mods.control || mods.alt || mods.function {
            return false;
        }
        match key.key.as_str() {
            "right" | "down" | "pagedown" => self.turn(1, cx),
            "left" | "up" | "pageup" => self.turn(-1, cx),
            "space" if allow_space => self.turn(if mods.shift { -1 } else { 1 }, cx),
            "home" => {
                self.visit(0, cx);
            }
            "end" => {
                self.visit(self.model.deck().slides.len() - 1, cx);
            }
            _ => return false,
        }
        true
    }
}

pub(super) struct Presentation {
    workspace: Entity<Workspace>,
    pub(super) focus: FocusHandle,
    #[cfg(all(target_os = "macos", any(test, feature = "study-window-check")))]
    pub(super) capture_requested: std::cell::Cell<bool>,
}

impl Presentation {
    #[cfg(all(target_os = "macos", any(test, feature = "study-window-check")))]
    pub(super) fn for_capture(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            focus: cx.focus_handle(),
            capture_requested: Default::default(),
        }
    }

    pub(super) fn new(
        workspace: Entity<Workspace>,
        origin: Option<AnyWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        window.set_window_title(workspace.read(cx).label("mode-present"));
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        if let Some(origin) = origin {
            let source = workspace.downgrade();
            cx.on_release(move |_, cx| {
                cx.defer(move |cx| {
                    let _ = source.update(cx, |this, cx| {
                        this.presentation = None;
                        let _ = origin.update(cx, |_, window, cx| {
                            window.activate_window();
                            this.restore_focus(window, cx);
                        });
                        cx.notify();
                    });
                });
            })
            .detach();
        }
        Self {
            workspace,
            focus,
            #[cfg(all(target_os = "macos", any(test, feature = "study-window-check")))]
            capture_requested: Default::default(),
        }
    }
}

impl gpui_kit::Render for Presentation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let factor = (f32::from(size.width) / 960.).min(f32::from(size.height) / 540.);
        let workspace = self.workspace.read(cx);
        div()
            .id("slides-presentation")
            .debug_selector(|| "slides-presentation".into())
            .size_full()
            .overflow_hidden()
            .flex()
            .justify_center()
            .items_center()
            .bg(gpui_kit::rgb(0x000000))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    window.remove_window();
                } else if this.workspace.update(cx, |workspace, cx| workspace.navigate(event, true, cx)) {
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.standard_click() && !matches!(event, ClickEvent::Keyboard(_)) {
                    let delta = if matches!(event, ClickEvent::Mouse(mouse) if mouse.up.modifiers.shift) { -1 } else { 1 };
                    this.workspace.update(cx, |workspace, cx| workspace.turn(delta, cx));
                }
            }))
            .child(workspace.passive_slide(factor))
    }
}
