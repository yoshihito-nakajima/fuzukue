//! Native private slides within each Files pane.
mod evidence;
mod model;
mod modes;
mod storage;
mod selection_context;
#[cfg(test)]
mod tests;
mod view;

use anyhow::{ensure, Context as _, Result};
use fuzukue_i18n::Locale;
use fuzukue_reading::deck::{Deck, Slide};
use gpui_kit::{
    component::{button::ButtonVariants as _, h_flex, input::TextareaState},
    div,
    prelude::*,
    px, AnyWindowHandle, App, Context, Entity, FocusHandle, PathPromptOptions, Pixels, Point,
    PromptButton, PromptLevel, Window, WindowHandle,
};

use super::{Content, DocumentFile, FilesTab, Listing, MAX_DOCUMENT_VIEW_BYTES};
use model::{Action, Field, Model, Motion};
pub(crate) use modes::Mode;
use modes::Presentation;
use storage::{Format, Pictures, Saved};

fn new_id() -> String {
    format!("s{:032x}", rand::random::<u128>())
}

fn blank(locale: Locale) -> Deck {
    let mut deck = Deck::new(locale.text("slides-untitled"));
    deck.extra.insert("private".into(), true.into());
    deck.slides.push(Slide::new(new_id(), ""));
    deck
}

pub(crate) struct Loaded(Model, Pictures, Option<Saved>, Option<selection_context::Origin>);

pub(super) enum SlideOpen {
    Files {
        mode: Mode,
        window: Option<AnyWindowHandle>,
    },
    Chat {
        opening: Option<crate::EditorTab>,
    },
}

// Keep the source separate from Saved. A host import has an identity for
// reopening, but only the local picker can establish a writable destination.
pub(super) struct SlideTask {
    _task: gpui_kit::Task<()>,
    origin: SlideOpen,
    source: Option<DocumentFile>,
}

// A PDF explicitly selected for conversion can also be shown natively. Keep
// its bytes only for this pane; never try to reopen a path found in a deck.
struct Opened {
    slides: Loaded,
    pdf: Option<Vec<u8>>,
}

impl Opened {
    fn import(name: &str, bytes: Vec<u8>) -> Result<Self> {
        let pdf = name
            .to_ascii_lowercase()
            .ends_with(".pdf")
            .then(|| bytes.clone());
        Ok(Self {
            slides: Loaded::from_bytes(name, bytes)?,
            pdf,
        })
    }

    fn local(path: std::path::PathBuf) -> Result<Self> {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            return Self::import(
                "local.pdf",
                storage::read(&path, fuzukue_reading::deck::MAX_JSON)?,
            );
        }
        let (deck, saved) = storage::local(path)?;
        Ok(Self {
            slides: Loaded::new(deck, saved)?,
            pdf: None,
        })
    }
}

pub(crate) fn read_local(path: &std::path::Path, limit: usize) -> Result<Vec<u8>> {
    storage::read(path, limit)
}

impl Loaded {
    pub(crate) fn from_local_deck(path: std::path::PathBuf) -> Result<Self> {
        ensure!(
            path.to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".slides.json"),
            "Expected .slides.json"
        );
        let (deck, saved) = storage::local(path)?;
        Self::new(deck, saved)
    }

    pub(crate) fn from_bytes(name: &str, bytes: Vec<u8>) -> Result<Self> {
        let revision = fuzukue_server_protocol::source_reference::SourceRevision::from_bytes(&bytes);
        let mut loaded = Self::new(storage::import(name, bytes)?, None)?;
        if name.ends_with(".slides.json") {
            loaded.3 = Some(selection_context::Origin::new(revision, loaded.0.deck())?);
        }
        Ok(loaded)
    }

    fn new(deck: Deck, saved: Option<Saved>) -> Result<Self> {
        let model = Model::new(deck, saved.is_none())?;
        let images = storage::pictures(model.deck(), Pictures::new())?;
        Ok(Self(model, images, saved, None))
    }
}

pub(crate) fn picker(prompt: &str) -> PathPromptOptions {
    PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.to_owned().into()),
    }
}

impl FilesTab {
    pub(super) fn slide_actions(&self, cx: &Context<Self>) -> impl IntoElement {
        use crate::sizes::touch_button;
        let selected = match &self.listing {
            Listing::Rows(rows) => self
                .selected_index(rows)
                .filter(|&i| !self.row_is_folder(i) && storage::input(&rows[i].name)),
            _ => None,
        };
        let native = matches!((&self.listing, selected), (Listing::Rows(rows), Some(index))
            if rows[index].name.to_ascii_lowercase().ends_with(".slides.json"));
        let document = matches!((&self.listing, selected), (Listing::Rows(rows), Some(i))
            if rows[i].name.to_ascii_lowercase().ends_with(".pdf") || rows[i].name.ends_with(".study.md"));
        h_flex()
            .id(self.pane.id("slides"))
            .w_full()
            .flex_none()
            .overflow_x_scroll()
            .gap_1()
            .px_2()
            .py_1()
            .when_some(selected, |row, index| {
                row.when(document, |row| {
                    row.child(
                        touch_button(self.pane.id("document-modes"))
                            .primary()
                            .child(self.locale.text("document-modes-open"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_row(index, window, cx)
                            })),
                    )
                })
                .when(native, |row| {
                    row.children(Mode::ALL.map(|mode| {
                        touch_button(self.pane.id(mode.key()))
                            .ghost()
                            .child(self.locale.text(mode.key()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_slide_row_in(
                                    index,
                                    mode,
                                    Some(window.window_handle()),
                                    cx,
                                );
                            }))
                    }))
                })
                .when(!native, |row| {
                    row.child(
                        touch_button(self.pane.id("from-file"))
                            .primary()
                            .child(self.locale.text("slides-from"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_slide_row(index, cx)),
                            ),
                    )
                })
                .when(!document, |row| {
                    row.child(
                        touch_button(self.pane.id("open-source"))
                            .ghost()
                            .child(self.locale.text("slides-original"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Listing::Rows(rows) = &this.listing {
                                    if let Some(id) =
                                        rows.get(index).and_then(|r| r.key.document_id.clone())
                                    {
                                        let _ = this.client.update(cx, |client, cx| {
                                            client.open_document_id(id, window, cx)
                                        });
                                    }
                                }
                            })),
                    )
                })
            })
            .child(
                touch_button(self.pane.id("new-slides"))
                    .ghost()
                    .child(self.locale.text("slides-new"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let deck = blank(this.locale);
                        this.load_slides(
                            async move {
                                Ok(Some(Opened {
                                    slides: Loaded::new(deck, None)?,
                                    pdf: None,
                                }))
                            },
                            None,
                            SlideOpen::Files {
                                mode: Mode::Edit,
                                window: None,
                            },
                            cx,
                        );
                    })),
            )
            .child(
                touch_button(self.pane.id("local-slides"))
                    .ghost()
                    .child(self.locale.text("slides-local"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let choice = cx.prompt_for_paths(picker(this.locale.text("slides-local")));
                        this.load_slides(
                            async move {
                                let Some(path) = choice.await??.and_then(|mut paths| paths.pop())
                                else {
                                    return Ok(None);
                                };
                                smol::unblock(move || Opened::local(path).map(Some)).await
                            },
                            None,
                            SlideOpen::Files {
                                mode: Mode::Edit,
                                window: None,
                            },
                            cx,
                        );
                    })),
            )
            .when(self.slide_task.is_some(), |row| {
                row.child(self.locale.text("slides-loading"))
            })
    }

    pub(super) fn open_slide_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let mode = match &self.listing {
            Listing::Rows(rows)
                if rows
                    .get(index)
                    .is_some_and(|row| row.name.to_ascii_lowercase().ends_with(".slides.json")) =>
            {
                Mode::Read
            }
            _ => Mode::Edit,
        };
        self.open_slide_row_in(index, mode, None, cx);
    }

    fn open_slide_row_in(
        &mut self,
        index: usize,
        mode: Mode,
        window: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        let (Listing::Rows(rows), Some(folder)) = (&self.listing, &self.history.current) else {
            return;
        };
        let Some(row) = rows.get(index) else { return };
        let Some(id) = row.key.document_id.clone() else {
            self.slide_error = Some(format!(
                "{} {}",
                self.locale.text("slides-error"),
                self.locale.text("slides-host")
            ));
            cx.notify();
            return;
        };
        let file = DocumentFile {
            id,
            locator: super::DocumentLocator {
                toryo_id: folder.root.toryo_id.clone(),
                root_id: folder.root.root_id.clone(),
                relative_path: row.key.path.clone(),
            },
        };
        if self.client.upgrade().is_some_and(|client| {
            client.read(cx).document_has_local_changes(&file.id, cx)
        }) {
            self.slide_error = Some(self.locale.text("slides-unsaved-source").into());
            cx.notify();
            return;
        }
        self.open_slide_file(file, row.size, SlideOpen::Files { mode, window }, cx);
    }

    pub(super) fn open_slide_file(
        &mut self,
        file: DocumentFile,
        size: Option<u64>,
        origin: SlideOpen,
        cx: &mut Context<Self>,
    ) {
        let source = file.clone();
        let (address, locale, renderer) = (self.address, self.locale, cx.svg_renderer());
        self.load_slides(
            async move {
                let hint = locale.text("slides-host");
                let bytes = if matches!(file.media(), super::Media::Pdf) {
                    ensure!(
                        size.is_none_or(|s| s <= 32 * 1024 * 1024),
                        "PDF exceeds 32 MiB"
                    );
                    let Content::Pdf { bytes, .. } = file.read(address, locale, renderer).await?
                    else {
                        anyhow::bail!("Expected PDF")
                    };
                    bytes
                } else {
                    ensure!(
                        size.is_none_or(|s| s <= MAX_DOCUMENT_VIEW_BYTES as u64),
                        "{hint}"
                    );
                    file.read_bounded_text(address, MAX_DOCUMENT_VIEW_BYTES)
                        .await
                        .context(hint)?
                        .text
                        .into_bytes()
                };
                smol::unblock(move || {
                    let mut opened = Opened::import(&file.locator.relative_path, bytes)?;
                    if let Some(origin) = &mut opened.slides.3 { origin.file = Some(file); }
                    Ok(Some(opened))
                })
                .await
            },
            Some(source),
            origin,
            cx,
        );
    }

    pub(super) fn loading_deck(&self, file: &DocumentFile) -> bool {
        self.slide_task.as_ref().and_then(|task| task.source.as_ref()) == Some(file)
    }

    pub(super) fn cancel_chat_slides(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.slide_task.as_ref().map(|task| &task.origin),
            Some(SlideOpen::Chat { .. })
        ) {
            self.slide_task = None;
            cx.notify();
        }
    }

    fn load_slides(
        &mut self,
        future: impl std::future::Future<Output = Result<Option<Opened>>> + 'static,
        source: Option<DocumentFile>,
        origin: SlideOpen,
        cx: &mut Context<Self>,
    ) {
        self.cancel_chat_slides(cx);
        if self.slides.is_some() || self.slide_task.is_some() {
            return;
        }
        self.slide_error = None;
        let task = cx.spawn(async move |view, cx| {
            let result = future.await;
            let _ = view.update(cx, |this, cx| {
                let Some(SlideTask { source, origin, .. }) = this.slide_task.take() else {
                    return;
                };
                cx.notify();
                if this.slides.is_some() {
                    return;
                }
                let (mode, window) = match origin {
                    SlideOpen::Files { mode, window } => (mode, window),
                    SlideOpen::Chat { opening } => {
                        let Some(client) = this.client.upgrade() else {
                            return;
                        };
                        let client = client.read(cx);
                        if client.address != this.address
                            || client.close_request.is_some()
                            || client.selected_opening != opening
                            || client.right_area != Some(crate::RightArea::Files)
                            || client.files_panes.right() != Some(&cx.entity())
                            || this.reference_only
                        {
                            return;
                        }
                        (Mode::Edit, None)
                    }
                };
                if source.as_ref().is_some_and(|file| {
                    this.client.upgrade().is_some_and(|client| {
                        client.read(cx).document_has_local_changes(&file.id, cx)
                    })
                }) {
                    this.slide_error = Some(this.locale.text("slides-unsaved-source").into());
                    return;
                }
                match result {
                    Err(e) => {
                        this.slide_error =
                            Some(format!("{} {e:#}", this.locale.text("slides-error")))
                    }
                    Ok(None) => {}
                    Ok(Some(Opened { slides, pdf })) => {
                        let workspace =
                            Workspace::embed_loaded(slides, this.locale, mode, None, cx);
                        workspace.update(cx, |w, _| w.focus_on_open = mode != Mode::Present);
                        this.slide_view = Some(cx.new(|cx| {
                            crate::rich_document::Viewer::for_slides(
                                workspace.clone(),
                                this.locale,
                                this.address,
                                pdf,
                                cx,
                            )
                        }));
                        cx.subscribe(&workspace, |this, workspace, _: &Exit, cx| {
                            if this.slides.as_ref() != Some(&workspace) {
                                return;
                            }
                            this.slides = None;
                            this.slide_view = None;
                            this.slide_source = None;
                            this.load_listing(cx);
                        })
                        .detach();
                        if let Some(window) = window.filter(|_| mode == Mode::Present) {
                            let _ = window.update(cx, |_, window, cx| {
                                workspace.update(cx, |workspace, cx| {
                                    workspace.set_mode(mode, window, cx);
                                });
                            });
                        }
                        this.slides = Some(workspace);
                        this.slide_source = source;
                    }
                }
            });
        });
        self.slide_task = Some(SlideTask {
            _task: task,
            source,
            origin,
        });
        cx.notify();
    }

    pub(super) fn protect_slides(&self, cx: &App) -> bool {
        self.slides.as_ref().is_some_and(|s| s.read(cx).protected())
    }
}

pub(crate) struct Exit;
impl gpui_kit::EventEmitter<Exit> for Workspace {}

struct Drag {
    start: Point<Pixels>,
    scale: f32,
    motion: Motion,
}
impl Drag {
    fn update(&mut self, position: Point<Pixels>) {
        self.motion.dx = (f32::from(position.x - self.start.x) / self.scale).into();
        self.motion.dy = (f32::from(position.y - self.start.y) / self.scale).into();
    }
}

pub(crate) struct Workspace {
    model: Model,
    origin: Option<selection_context::Origin>,
    pictures: Pictures,
    saved: Option<Saved>,
    locale: Locale,
    pub(super) focus: FocusHandle,
    field: Option<(Field, Entity<TextareaState>)>,
    paused: Option<PausedEdit>,
    mode: Mode,
    presentation: Option<WindowHandle<Presentation>>,
    launch_pending: bool,
    embedded: bool,
    pub(crate) chat_below: bool,
    focus_on_open: bool,
    popup: Option<evidence::Popup>,
    paired_pdf: Option<gpui_kit::WeakEntity<gpui_pdf::PdfView>>,
    drag: Option<Drag>,
    area: [f32; 2],
    width: f32,
    panel: bool,
    pub(super) busy: bool,
    notice: Option<String>,
}

struct PausedEdit {
    page: usize,
    selected: Vec<usize>,
    field: Option<(Field, Entity<TextareaState>)>,
}

impl Workspace {
    fn new(Loaded(model, pictures, saved, origin): Loaded, locale: Locale, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            this.replace_pictures(Pictures::new(), None, cx);
            this.release_evidence(cx);
        })
        .detach();
        Self {
            model,
            origin,
            pictures,
            saved,
            locale,
            focus: cx.focus_handle(),
            field: None,
            paused: None,
            mode: Mode::Edit,
            presentation: None,
            launch_pending: false,
            embedded: false,
            chat_below: false,
            focus_on_open: true,
            popup: None,
            paired_pdf: None,
            drag: None,
            area: [480., 270.],
            width: 0.,
            panel: false,
            busy: false,
            notice: None,
        }
    }
    // GPUI retains raw RenderImage atlas entries until explicitly released.
    fn replace_pictures(&mut self, next: Pictures, mut window: Option<&mut Window>, cx: &mut App) {
        for (src, frame) in std::mem::replace(&mut self.pictures, next) {
            if !self.pictures.contains_key(&src) {
                cx.drop_image(frame, window.as_deref_mut());
            }
        }
    }

    pub(crate) fn protected(&self) -> bool {
        self.busy || self.model.dirty || self.has_draft() || self.drag.is_some()
    }

    #[cfg(all(target_os = "macos", any(test, feature = "study-window-check")))]
    pub(crate) fn stage_window(&self) -> Option<AnyWindowHandle> {
        self.presentation.map(Into::into)
    }

    #[cfg(all(target_os = "macos", feature = "study-window-check"))]
    pub(crate) fn prepare_capture(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let index = self
            .model
            .slide()
            .items
            .iter()
            .position(|item| item.id == "explanation")
            .context("Missing fixture lecture")?;
        self.model.select(index, false);
        let text = format!(
            "{}\n\n{}",
            self.model.value(Field::Text),
            self.locale.text("slides-draft")
        );
        self.model.edit(Field::Text, text)?;
        self.model
            .edit(Field::Notes, "PRIVATE STAGE SENTINEL".into())?;
        cx.notify();
        Ok(())
    }

    #[cfg(all(target_os = "macos", feature = "study-window-check"))]
    pub(crate) fn layout_ready(&self) -> bool {
        self.width > 0. && self.area[0] > 0. && self.area[1] > 0.
    }

    #[cfg(test)]
    pub(crate) fn test_deck(&self) -> &Deck {
        self.model.deck()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_input(&self) -> Option<Entity<TextareaState>> {
        self.field.as_ref().map(|(_, input)| input.clone())
    }

    fn has_draft(&self) -> bool {
        self.field.is_some()
            || self
                .paused
                .as_ref()
                .is_some_and(|edit| edit.field.is_some())
    }
    fn label(&self, key: &str) -> &'static str {
        self.locale.text(&format!("slides-{key}"))
    }
    fn fail(&mut self, e: anyhow::Error, cx: &mut Context<Self>) {
        self.notice = Some(format!("{} {e:#}", self.label("error")));
        cx.notify();
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        ensure!(!self.busy(), "{}", self.label("loading"));
        if let Some(paused) = self.paused.as_mut().filter(|edit| edit.field.is_some()) {
            let (field, input) = paused.field.as_ref().unwrap();
            ensure!(
                !crate::composing(input, window, cx),
                "{}",
                self.label("ime")
            );
            let input = input.read(cx).value().to_string();
            std::mem::swap(&mut self.model.page, &mut paused.page);
            std::mem::swap(&mut self.model.selected, &mut paused.selected);
            let result = self.model.edit(*field, input);
            std::mem::swap(&mut self.model.page, &mut paused.page);
            std::mem::swap(&mut self.model.selected, &mut paused.selected);
            result?;
            paused.field = None;
        }
        if let Some((field, input)) = &self.field {
            ensure!(
                !crate::composing(input, window, cx),
                "{}",
                self.label("ime")
            );
            self.model
                .edit(*field, input.read(cx).value().to_string())?;
            self.end_field(window, cx);
        }
        self.paused = None;
        Ok(())
    }
    fn end_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Field::Text, _)) = self.field.take() {
            if let Some(&index) = self.model.selected.first() {
                self.model.select(index, false);
            }
        }
        self.focus.focus(window, cx);
    }
    fn start(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.model.value(field).to_owned();
        let input = cx.new(|cx| {
            let mut input =
                TextareaState::new(window, cx).rows(if field == Field::Notes { 3 } else { 2 });
            input.set_value(value, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
            input
        });
        self.field = Some((field, input));
        cx.notify();
    }
    fn action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.model.apply(action)?;
        if matches!(
            action,
            Action::Insert(_) | Action::Go(_) | Action::Add | Action::Duplicate
        ) && self.width < 640.
        {
            self.panel = false;
        }
        if matches!(
            action,
            Action::Undo | Action::Redo | Action::Delete | Action::Remove
        ) {
            let next = storage::pictures(self.model.deck(), self.pictures.clone())?;
            self.replace_pictures(next, Some(window), cx);
        }
        if matches!(action, Action::Insert("text" | "note" | "math")) {
            self.start(Field::Text, window, cx)
        }
        Ok(())
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        let mut next = None;
        self.model.paste(|deck| {
            // The source image may have been removed since copying it.
            next = Some(storage::pictures(deck, self.pictures.clone())?);
            Ok(())
        })?;
        if let Some(next) = next {
            self.replace_pictures(next, Some(window), cx);
        }
        Ok(())
    }

    fn image(&mut self, replace: bool, cx: &mut Context<Self>) {
        let index = if replace {
            self.model.selected.first().copied()
        } else {
            None
        };
        let page = self.model.page;
        let mut next = self.model.deck().clone();
        let previous = self.pictures.clone();
        self.busy = true;
        let choice = cx.prompt_for_paths(picker(self.label("image")));
        cx.spawn(async move |view, cx| {
            let result: Result<_> = async {
                let Some(path) = choice.await??.and_then(|mut p| p.pop()) else {
                    return Ok(None);
                };
                cx.background_executor()
                    .spawn(async move {
                        let item = storage::picture(&path)?;
                        let items = &mut next.slides[page].items;
                        if let Some(index) = index {
                            ensure!(items[index].kind == "image", "Expected image");
                            items[index].src = item.src;
                            items[index].crop = None;
                        } else {
                            items.push(item);
                        }
                        next.validate()?;
                        let pictures = storage::pictures(&next, previous)?;
                        Ok(Some((next, pictures)))
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                let added = result.and_then(|loaded| {
                    if let Some((deck, pictures)) = loaded {
                        this.model.editor.change(|current| {
                            *current = deck;
                            Ok(())
                        })?;
                        this.model.rebind();
                        this.model.dirty = true;
                        this.model.selected.clear();
                        this.model
                            .select(index.unwrap_or(this.model.slide().items.len() - 1), false);
                        this.panel = false;
                        this.replace_pictures(pictures, None, cx);
                    }
                    Ok(())
                });
                if let Err(e) = added {
                    this.fail(e, cx)
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, format: Format, copy: bool, cx: &mut Context<Self>) {
        let old = if !copy && format == Format::Json {
            self.saved.clone()
        } else {
            None
        };
        let choice = if old.is_none() {
            let Some(directory) = dirs::document_dir().or_else(dirs::home_dir) else {
                self.fail(anyhow::anyhow!("Missing local folder"), cx);
                return;
            };
            Some(cx.prompt_for_new_path(&directory, Some(format.suggestion())))
        } else {
            None
        };
        let deck = self.model.deck().clone();
        self.busy = true;
        cx.spawn(async move |view, cx| {
            let result: Result<_> = async {
                let path = if let Some(choice) = choice {
                    let Some(path) = choice.await?? else {
                        return Ok(None);
                    };
                    path
                } else {
                    old.as_ref().unwrap().path.clone()
                };
                cx.background_executor()
                    .spawn(async move {
                        let saved = storage::output(&deck, format, &path, old.as_ref())?;
                        Ok(Some((path, saved)))
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Err(e) => this.fail(e, cx),
                    Ok(None) => {}
                    Ok(Some((path, saved))) => {
                        if saved.is_some() {
                            this.saved = saved;
                            this.model.dirty = false
                        }
                        this.notice = Some(format!("{}  {}", this.label("saved"), path.display()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn exit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.mode() == Mode::Present {
            self.set_mode(self.mode, window, cx);
            return;
        }
        if !self.protected() {
            cx.emit(Exit);
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            self.label("discard"),
            Some(self.label("private")),
            &[
                PromptButton::cancel(self.label("stay")),
                PromptButton::new(self.label("leave")),
            ],
            cx,
        );
        self.busy = true;
        cx.spawn(async move |view, cx| {
            let discard = matches!(answer.await, Ok(1));
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                if discard {
                    cx.emit(Exit)
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(all(target_os = "macos", any(test, feature = "study-window-check")))]
pub(crate) fn capture(png: std::path::PathBuf) -> Result<()> {
    #[cfg(feature = "study-window-check")]
    if let Ok(scene) = std::env::var("FUZUKUE_SHOT_SLIDES_EVIDENCE") {
        return evidence::capture(png, scene);
    }
    let mut loaded = Loaded::new(
        storage::import(
            "tide.slides.json",
            include_bytes!("../../../../../fuzukue-reading/tests/fixtures/tide.slides.json")
                .to_vec(),
        )?,
        None,
    )?;
    loaded.0.select(2, false);
    loaded.0.apply(Action::CopyObjects)?;
    loaded.0.select(1, true);
    let locale = std::env::var("FUZUKUE_HARNESS_LANG")
        .ok()
        .and_then(|s| Locale::supported(&s))
        .unwrap_or(Locale::JAPANESE);
    let mode = match std::env::var("FUZUKUE_SHOT_SLIDES_MODE").as_deref() {
        Ok("read") => Mode::Read,
        Ok("present") => Mode::Present,
        Ok("edit") | Err(std::env::VarError::NotPresent) => Mode::Edit,
        _ => anyhow::bail!("FUZUKUE_SHOT_SLIDES_MODE must be read, edit or present"),
    };
    if mode == Mode::Present {
        // Keep the isolated capture runner as the owner of the capture window.
        // The same presentation root and macOS full-screen operation are used here.
        return crate::rich_document::study_window_check::capture(
            png,
            move |cx| {
                let workspace = cx.new(|cx| Workspace::new(loaded, locale, cx));
                Presentation::for_capture(workspace, cx)
            },
            |view, window| {
                if !view.capture_requested.replace(true) {
                    window.toggle_simple_fullscreen();
                    return false;
                }
                window.is_simple_fullscreen()
            },
        );
    }
    let narrow = std::env::var_os("FUZUKUE_SHOT_SLIDES_NARROW").is_some();
    let ready: fn(&Workspace, &mut Window) -> bool = if narrow {
        |v, window| {
            if window.viewport_size().width > px(420.) {
                window.resize(gpui_kit::size(px(420.), px(680.)));
                return false;
            }
            v.width > 0. && v.width < 640. && v.area[0] > 360.
        }
    } else {
        |v, _| v.width > 900. && v.area[0] > 500.
    };
    crate::rich_document::study_window_check::capture(
        png,
        move |cx| {
            let mut workspace = Workspace::new(loaded, locale, cx);
            workspace.mode = mode;
            workspace
        },
        ready,
    )
}
