//! Exercise conversation_row and its production handler. Only the desktop
//! launcher is a fixture, supplied by shot.sh in an isolated PATH.
use std::{fs, time::Duration};

use anyhow::{ensure, Context as _, Result};
use gpui_kit::{
    base::TextSelection, point, px, AppContext as _, AsyncApp, ListAlignment, ListState,
    MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, TouchEvent, TouchId, TouchPhase,
};

use super::{sidebar_resize::mouse_drag, Runner};
use crate::transcript::{Line, Role, Transcript};

const HTTP: &str = "http://example.invalid/notes";
const HTTPS: &str = "https://example.invalid/a%20b?x=1&y=2#section";

impl Runner {
    pub(super) async fn verify_chat_links(&self, cx: &mut AsyncApp) -> Result<()> {
        let log = std::env::var("FUZUKUE_SHOT_BROWSER_LOG").context("Missing isolated browser")?;
        let root = std::env::var("FUZUKUE_SHOT_DOCUMENT_ROOT")?;
        let path = fuzukue_view::encode_file_path(&root);
        self.wait(cx, "initial tabs", |view| !view.tab_busy && !view.fetching)
            .await?;
        self.update(cx, |view, window, cx| {
            view.load_threads(Some("Chat links".into()), window, cx);
        })?;
        self.wait(cx, "new chat", |v| v.transcript.is_some() && !v.tab_busy)
            .await?;

        self.link_rows(
            cx,
            &[
                format!("[HTTP notes]({HTTP})"),
                format!("[HTTPS reference]({HTTPS})"),
                "[Unavailable browser](https://example.invalid/failure)".into(),
                "[Unsupported link](shell:AppsFolder)".into(),
            ],
        )?;
        self.link_gesture(cx, 0, Gesture::Mouse(MouseButton::Right))?;
        self.link_gesture(cx, 1, Gesture::Select)?;
        self.capture(cx, "chat-link-selection.png")?;
        self.link_gesture(cx, 0, Gesture::Mouse(MouseButton::Left))?;
        self.wait(cx, "HTTP handoff", |_| {
            fs::read_to_string(&log).is_ok_and(|s| s == format!("{HTTP}\n"))
        })
        .await?;
        self.link_gesture(cx, 1, Gesture::Mouse(MouseButton::Middle))?;
        self.wait(cx, "HTTPS handoff", |_| {
            fs::read_to_string(&log).is_ok_and(|s| s == format!("{HTTP}\n{HTTPS}\n"))
        })
        .await?;
        self.link_gesture(cx, 2, Gesture::Tap)?;
        self.wait_link_warning(cx).await?;
        self.capture(cx, "chat-link-browser-error.png")?;
        self.link_gesture(cx, 3, Gesture::Mouse(MouseButton::Left))?;
        self.wait_link_warning(cx).await?;
        self.capture(cx, "chat-link-unsupported.png")?;

        self.link_rows(
            cx,
            &[
                format!("[DELIVERY.md]({path}/DELIVERY.md)"),
                format!("[図 1.png](file://{path}/%E5%9B%B3%201.png)"),
                "[Field notes](./notes/chapter2/field-notes.md)".into(),
                format!("[Missing file]({path}/unavailable.md)"),
            ],
        )?;
        self.link_gesture(cx, 0, Gesture::Mouse(MouseButton::Left))?;
        self.wait_visible(cx, "files-right-preview-text").await?;
        self.capture(cx, "chat-link-delivery.png")?;
        self.link_gesture(cx, 1, Gesture::Tap)?;
        self.wait_visible(cx, "files-right-preview-image").await?;
        self.update(cx, |_, window, _| {
            let preview = window
                .shot_element_bounds("files-right-preview")
                .context("Missing preview")?;
            let image = window
                .shot_element_bounds("files-right-preview-image")
                .context("Missing image")?;
            ensure!(
                image.bottom() <= preview.bottom() && image.right() <= preview.right(),
                "Chat image was clipped: image {image:?}, preview {preview:?}"
            );
            Ok::<_, anyhow::Error>(())
        })??;
        self.capture(cx, "chat-link-image.png")?;
        self.link_gesture(cx, 2, Gesture::Mouse(MouseButton::Left))?;
        self.wait_visible(cx, "files-right-preview-text").await?;
        self.capture(cx, "chat-link-relative.png")?;
        self.link_gesture(cx, 3, Gesture::Mouse(MouseButton::Left))?;
        self.wait_link_warning(cx).await?;
        self.assert_visible(cx, "files-right-preview-text", true)?;
        self.capture(cx, "chat-link-unavailable.png")?;

        // The right pane is still at its roots. No deck row has been listed or selected.
        self.link_rows(
            cx,
            &[
                format!("[Garden slides](file://{path}/%E5%BA%AD%201.slides.json)"),
                format!("[Other slides]({path}/other.slides.json)"),
                format!("[Missing slides]({path}/missing.slides.json)"),
                "[Garden study](./%E5%BA%AD%201.study.md)".into(),
                format!("[Delivery]({path}/DELIVERY.md)"),
            ],
        )?;
        self.link_gesture(cx, 2, Gesture::Mouse(MouseButton::Left))?;
        self.wait_link_warning(cx).await?;
        self.assert_visible(cx, "files-right-preview-text", true)?;
        self.assert_visible(cx, "slides-strip", false)?;
        self.link_gesture(cx, 0, Gesture::Mouse(MouseButton::Left))?;
        self.wait_visible(cx, "slides-strip").await?;
        self.assert_visible(cx, "files-right-preview-text", false)?;
        self.wait_visible(cx, "slides-evidence-badge-0").await?;
        self.click(cx, "slides-evidence-badge-0")?;
        self.wait_visible(cx, "slides-evidence-image").await?;
        self.assert_visible(cx, "slides-evidence-answer", true)?;
        self.capture(cx, "chat-link-evidence.png")?;
        self.click(cx, "slides-evidence-questions")?;
        self.wait_visible(cx, "slides-evidence-directory").await?;
        self.capture(cx, "chat-link-evidence-questions.png")?;
        self.click(cx, "slides-evidence-question-1")?;
        self.wait_visible(cx, "slides-evidence-no-image").await?;
        self.click(cx, "slides-evidence-translation")?;
        self.capture(cx, "chat-link-evidence-missing.png")?;
        self.key(cx, "escape")?;
        self.assert_visible(cx, "slides-evidence-dialog", false)?;
        self.click(cx, "slides-evidence-badge-1")?;
        self.wait_visible(cx, "slides-evidence-no-image").await?;
        self.assert_visible(cx, "slides-evidence-next", false)?;
        self.click(cx, "slides-evidence-original")?;
        self.capture(cx, "chat-link-evidence-restricted.png")?;
        self.click(cx, "slides-evidence-close")?;
        self.click(cx, "slides-object-0")?;
        self.key(cx, "ctrl-d")?;
        self.wait_visible(cx, "slides-grip-4").await?;
        self.capture(cx, "chat-link-edit.png")?;
        for row in [1, 2] {
            self.link_gesture(cx, row, Gesture::Mouse(MouseButton::Left))?;
            self.wait_link_warning(cx).await?;
            self.assert_visible(cx, "slides-grip-4", true)?;
        }
        self.click(cx, "slides-mode-read")?;
        self.wait_visible(cx, "slides-read-navigation").await?;
        self.click(cx, "slides-evidence-item-0")?;
        self.wait_visible(cx, "slides-evidence-image").await?;
        self.wait_visible(cx, "slides-evidence-lesson-text").await?;
        self.capture(cx, "chat-link-lesson-read.png")?;
        self.click(cx, "slides-evidence-explanation")?;
        self.capture(cx, "chat-link-evidence-read.png")?;
        self.key(cx, "escape")?;
        self.link_gesture(cx, 0, Gesture::Tap)?;
        self.wait_visible(cx, "slides-strip").await?;
        self.assert_visible(cx, "slides-grip-4", true)?;
        self.link_gesture(cx, 4, Gesture::Mouse(MouseButton::Left))?;
        self.wait_visible(cx, "files-right-preview-text").await?;
        self.click(cx, "files-right-preview-close")?;
        self.wait_visible(cx, "slides-grip-4").await?;
        self.key(cx, "ctrl-z")?;
        self.assert_visible(cx, "slides-object-4", false)?;
        self.resize_scenario(cx, 780., 840.).await?;
        self.wait_visible(cx, "slides-canvas").await?;
        self.capture(cx, "chat-link-edit-narrow.png")?;
        self.click(cx, "slides-evidence")?;
        self.wait_visible(cx, "slides-evidence-dialog").await?;
        self.wait_visible(cx, "slides-evidence-lesson-text").await?;
        self.capture(cx, "chat-link-lesson-narrow.png")?;
        self.click(cx, "slides-evidence-glossary")?;
        self.capture(cx, "chat-link-evidence-narrow.png")?;
        self.key(cx, "escape")?;
        self.resize_scenario(cx, 1280., 900.).await?;
        // Leave an unsaved edit in Files while the study and PDF take the top pane.
        self.click(cx, "slides-object-0")?;
        self.key(cx, "ctrl-d")?;
        self.wait_visible(cx, "slides-grip-4").await?;
        self.link_gesture(cx, 3, Gesture::Mouse(MouseButton::Left))?;
        self.wait_visible(cx, "study-modes").await?;
        self.assert_visible(cx, "slides-strip", true)?;
        self.capture(cx, "chat-link-study.png")?;
        let (thread, input) = self.update(cx, |view, window, cx| {
            let thread = view.selected.clone().context("Study lost the chat")?;
            let input = view.drafts[&thread].input.clone();
            input.update(cx, |draft, cx| draft.set_value("Garden notes", window, cx));
            Ok::<_, anyhow::Error>((thread, input))
        })??;
        self.click(cx, "document-dock-below")?;
        self.wait_visible(cx, "document-dock-chat").await?;
        self.assert_visible(cx, "slides-strip", false)?;
        self.link_rows(cx, &["[Garden PDF](./garden.pdf)".into()])?;
        self.capture(cx, "document-dock-study.png")?;
        self.link_gesture(cx, 0, Gesture::Mouse(MouseButton::Left))?;
        self.wait_visible(cx, "pdf-page-image-0").await?;
        self.capture(cx, "document-dock-pdf.png")?;
        self.link_rows(cx, &["[Garden slides](./%E5%BA%AD%201.slides.json)".into()])?;
        self.link_gesture(cx, 0, Gesture::Mouse(MouseButton::Left))?;
        self.wait_visible(cx, "slides-grip-4").await?;
        self.update(cx, |view, window, cx| {
            let work = window.shot_element_bounds("document-dock-work").context("Missing top pane")?;
            let chat = window.shot_element_bounds("document-dock-chat").context("Missing chat")?;
            ensure!(work.size.width > px(620.) && work.size.width == chat.size.width && work.bottom() < chat.top());
            ensure!(view.selected.as_ref() == Some(&thread) && view.drafts[&thread].input == input);
            ensure!(input.read(cx).value().as_ref() == "Garden notes");
            Ok::<_, anyhow::Error>(())
        })??;
        self.capture(cx, "document-dock-slides.png")?;
        self.click(cx, "document-dock-history")?;
        self.assert_visible(cx, "history", false)?;
        self.assert_visible(cx, "chat-composer", true)?;
        self.resize_scenario(cx, 420., 780.).await?;
        self.capture(cx, "document-dock-input.png")?;
        self.click(cx, "document-dock-only")?;
        self.assert_visible(cx, "chat-composer", false)?;
        self.capture(cx, "document-dock-only.png")?;
        self.click(cx, "document-dock-restore")?;
        self.click(cx, "document-dock-history")?;
        self.wait_visible(cx, "history").await?;
        ensure!(
            fs::read_to_string(log)?
                == format!("{HTTP}\n{HTTPS}\nhttps://example.invalid/failure\n"),
            "Unexpected browser dispatch from chat"
        );
        Ok(())
    }

    fn link_rows(&self, cx: &mut AsyncApp, rows: &[String]) -> Result<()> {
        self.update(cx, |view, _, cx| {
            let mut chat = Transcript::default();
            for text in rows {
                chat.lines.push(Line {
                    cursor: chat.lines.len() as u64 + 1,
                    role: Role::Reply,
                    text: text.clone(),
                    result_id: None,
                    attachments: vec![],
                });
            }
            view.transcript = Some(chat);
            view.scroll = ListState::new(rows.len(), ListAlignment::Top, px(160.));
            cx.notify();
        })
    }

    async fn wait_link_warning(&self, cx: &mut AsyncApp) -> Result<()> {
        self.wait_visible(cx, "notification").await?;
        // Wait for the 400 ms entrance animation and any preceding toast's dismissal.
        smol::Timer::after(Duration::from_millis(450)).await;
        self.assert_visible(cx, "notification", true)
    }

    fn link_gesture(&self, cx: &mut AsyncApp, row: usize, gesture: Gesture) -> Result<()> {
        cx.update_window(self.handle, |_, window, cx| {
            window.draw(cx).clear(cx);
            let bounds = window
                .shot_element_bounds(&format!("conversation-reply-{row}"))
                .context("Missing Markdown row")?;
            let position = point(bounds.left() + px(6.), bounds.center().y);
            match gesture {
                Gesture::Select => {
                    mouse_drag(
                        window,
                        cx,
                        position,
                        position + point(px(72.), px(0.)),
                        |_, _| Ok(()),
                    )?;
                    ensure!(
                        !TextSelection::selected_text(window, cx).is_empty(),
                        "Cannot select link text"
                    );
                }
                Gesture::Tap => {
                    for phase in [TouchPhase::Started, TouchPhase::Ended] {
                        window.dispatch_event(
                            PlatformInput::Touch(TouchEvent {
                                id: TouchId(1),
                                phase,
                                position,
                                predicted_position: None,
                                force: None,
                            }),
                            cx,
                        );
                    }
                }
                Gesture::Mouse(button) => {
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            position,
                            button,
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            position,
                            button,
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                }
            }
            Ok(())
        })?
    }
}

enum Gesture {
    Mouse(MouseButton),
    Tap,
    Select,
}
