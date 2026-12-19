//! Resolve only explicit choices. Local paths and host document IDs have
//! separate read paths and only a local editable deck has a save revision.
use super::*;
use crate::files_tab::slide_editor::Loaded;
use crate::{document_browser::DocumentBrowser, document_content::Content};
use anyhow::{ensure, Context as _, Result};

impl Viewer {
    fn new_study_deck(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        ensure!(
            self.study.is_some()
                && !self.saving()
                && !self.source_is_dirty(cx)
                && !self.rename_pending,
            "{}",
            self.locale().text("slides-unsaved-source")
        );
        let source = self.paired_manuscript().unwrap_or(&self.document.source);
        let deck = fuzukue_reading::deck::from_study(source)?;
        let workspace = Workspace::embedded(
            deck,
            self.locale(),
            Slides::Read,
            self.study_section_id(),
            window,
            cx,
        )?;
        self.attach_deck(workspace, cx);
        Ok(())
    }

    pub(super) fn create_material(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modes.deck.is_some() || self.modes.task.is_some() {
            return;
        }
        if self.study.is_some() {
            match self.new_study_deck(window, cx) {
                Ok(()) => {
                    self.choose_surface(self.modes.request.unwrap_or(Surface::Edit), window, cx)
                }
                Err(e) => self.mode_error(e, cx),
            }
        } else if let Some(bytes) = self.remote_pdf().and_then(|p| p.read(cx).loaded_bytes()) {
            if bytes.len() > fuzukue_reading::deck::MAX_JSON {
                self.mode_error(anyhow::anyhow!("PDF exceeds 32 MiB"), cx);
                return;
            }
            let bytes = bytes.to_owned();
            self.load_pair(
                async move {
                    smol::unblock(move || {
                        Ok(Some(Pair::Deck(Loaded::from_bytes("source.pdf", bytes)?)))
                    })
                    .await
                },
                window,
                cx,
            );
        } else {
            self.modes.error = Some(self.locale().text("editor-study-pdf-not-ready").into());
            cx.notify();
        }
    }

    pub(super) fn mode_error(&mut self, error: anyhow::Error, cx: &mut Context<Self>) {
        self.modes.error = Some(format!(
            "{} {error:#}",
            self.locale().text("document-modes-error")
        ));
        cx.notify();
    }

    pub(super) fn pick_pair(
        &mut self,
        pdf: bool,
        host: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modes.task.is_some() || self.deck_busy(cx) {
            return;
        }
        let locale = self.locale();
        let key = if pdf {
            "document-modes-pdf-title"
        } else {
            "document-modes-material-title"
        };
        let allow_study = !pdf && self.study.is_none();
        if host {
            let Some(address) = self.address() else {
                return;
            };
            let view = cx.weak_entity();
            DocumentBrowser::open(address, locale, key, window, cx, move |file, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let renderer = cx.svg_renderer();
                    this.load_pair(
                        async move {
                            let name = file.locator.relative_path.to_ascii_lowercase();
                            if pdf {
                                ensure!(name.ends_with(".pdf"), "Expected .pdf");
                                let Content::Pdf { bytes, .. } =
                                    file.read(address, locale, renderer).await?
                                else {
                                    anyhow::bail!("Expected PDF")
                                };
                                return Ok(Some(Pair::Pdf(bytes)));
                            }
                            let study = allow_study && name.ends_with(".study.md");
                            ensure!(
                                study || name.ends_with(".slides.json"),
                                "Expected .slides.json"
                            );
                            let limit = if study {
                                fuzukue_server_protocol::MAX_DOCUMENT_BYTES
                            } else {
                                fuzukue_server_protocol::MAX_DOCUMENT_VIEW_BYTES
                            };
                            let source = file.read_bounded_text(address, limit).await?.text;
                            if study {
                                return Ok(Some(Pair::Study(source)));
                            }
                            smol::unblock(move || {
                                Ok(Some(Pair::Deck(Loaded::from_bytes(
                                    &name,
                                    source.into_bytes(),
                                )?.with_source(file))))
                            })
                            .await
                        },
                        window,
                        cx,
                    );
                });
            });
        } else {
            let executor = cx.background_executor().clone();
            let selection = cx.prompt_for_paths(slide_editor::picker(locale.text(key)));
            self.load_pair(
                async move {
                    let Some(path) = selection.await??.and_then(|mut paths| paths.pop()) else {
                        return Ok(None);
                    };
                    executor
                        .spawn(async move { Pair::local(path, pdf, allow_study).map(Some) })
                        .await
                },
                window,
                cx,
            );
        }
    }

    fn load_pair(
        &mut self,
        load: impl std::future::Future<Output = Result<Option<Pair>>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modes.task.is_some() {
            return;
        }
        self.modes.error = None;
        self.modes.task = Some(cx.spawn_in(window, async move |view, cx| {
            let result = load.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.modes.task = None;
                if let Err(e) = result.and_then(|pair| {
                    if let Some(pair) = pair {
                        this.apply_pair(pair, window, cx)?;
                    }
                    Ok(())
                }) {
                    this.mode_error(e, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn apply_pair(
        &mut self,
        pair: Pair,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        match pair {
            Pair::Pdf(bytes) => {
                ensure!(self.remote_pdf().is_none(), "PDF already open");
                let theme = cx.theme();
                let style = gpui_pdf::PdfStyle {
                    bg: theme.muted,
                    border: theme.border,
                    placeholder_bg: theme.secondary,
                    placeholder_fg: theme.muted_foreground,
                    header_fg: theme.foreground,
                    header_muted: theme.muted_foreground,
                };
                let locale = self.locale();
                let pdf = cx.new(|cx| {
                    // Never turn a document locator or deck metadata into a filesystem path.
                    let mut pdf = PdfView::from_bytes(
                        "paired.pdf".into(),
                        bytes,
                        Rc::new(move || style),
                        Rc::new(|| 1.),
                        cx,
                    );
                    pdf.set_fixed_locale(locale, cx);
                    pdf.fit_width(cx);
                    pdf
                });
                cx.subscribe(&pdf, |this, pdf, event, cx| {
                    this.document_pdf_event(&pdf, event, cx)
                })
                .detach();
                if self.is_slide_host() && self.modes.pdf.is_none() {
                    cx.on_release_in(window, |this, window, cx| {
                        if let Some(pdf) = this.modes.pdf.take() {
                            pdf.update(cx, |pdf, cx| pdf.release(window, cx));
                        }
                    })
                    .detach();
                }
                if let Some(old) = self.modes.pdf.replace(pdf) {
                    old.update(cx, |pdf, cx| pdf.release(window, cx));
                }
                if let (Some(deck), Some(pdf)) = (&self.modes.deck, &self.modes.pdf) {
                    deck.update(cx, |w, _| w.pair_pdf(pdf));
                }
                self.modes.mapped_page = None;
                self.follow_deck(cx);
            }
            Pair::Deck(loaded) => {
                ensure!(self.modes.deck.is_none(), "Deck already open");
                let workspace = Workspace::embed_loaded(
                    loaded,
                    self.locale(),
                    Slides::Read,
                    self.study_section_id(),
                    cx,
                );
                self.attach_deck(workspace, cx);
                self.choose_surface(self.modes.request.unwrap_or(Surface::Material), window, cx);
            }
            Pair::Study(source) => {
                ensure!(
                    self.study.is_none() && self.remote_pdf().is_some(),
                    "Expected an open PDF"
                );
                let mut study = study_reader::parse(&source).map_err(anyhow::Error::msg)?;
                // A manually chosen single PDF is the only source in this pairing.
                study.related.clear();
                let mut state = State::new(study, None);
                state.progress.show_pdf = true;
                state.progress.mode = if self.modes.request == Some(Surface::Material) {
                    Mode::Material
                } else {
                    Mode::Compare
                };
                if let Some(position) = self
                    .remote_pdf()
                    .and_then(|pdf| pdf.read(cx).reading_position())
                {
                    if let Some(i) = state
                        .study
                        .sections
                        .iter()
                        .position(|s| pdf_anchor(s).0 == position.page)
                    {
                        state.select(i);
                    }
                }
                self.study = Some(state);
                self.modes.manuscript = Some(source);
                self.modes.surface = Surface::Reader;
                if matches!(self.modes.request, Some(Surface::Edit | Surface::Present)) {
                    self.create_material(window, cx);
                } else {
                    self.modes.request = None;
                }
            }
        }
        cx.notify();
        Ok(())
    }
}

pub(super) enum Pair {
    Deck(Loaded),
    Study(String),
    Pdf(Vec<u8>),
}

impl Pair {
    pub(super) fn local(path: PathBuf, pdf: bool, allow_study: bool) -> Result<Self> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("Expected a filename")?
            .to_ascii_lowercase();
        if pdf {
            ensure!(name.ends_with(".pdf"), "Expected .pdf");
            return Ok(Self::Pdf(slide_editor::read_local(
                &path,
                fuzukue_reading::deck::MAX_JSON,
            )?));
        }
        if allow_study && name.ends_with(".study.md") {
            return Ok(Self::Study(String::from_utf8(slide_editor::read_local(
                &path,
                fuzukue_server_protocol::MAX_DOCUMENT_BYTES,
            )?)?));
        }
        Ok(Self::Deck(Loaded::from_local_deck(path)?))
    }
}
