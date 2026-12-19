//! Offline fixture shared by the macOS window check and GPUI interaction tests.
use super::*;
use crate::{
    document_content::DocumentFile,
    tabs::Tab,
    transcript::{Line, Role, Transcript},
};
use fuzukue_i18n::Locale;
use fuzukue_server_protocol::{Document, DocumentLocator, EditorTab, EditorTabTarget, Event, EventBody};
use gpui_kit::size;

const THREAD: &str = "garden";

fn tab(target: EditorTabTarget) -> Tab {
    Tab {
        opening: EditorTab { target, generation: 1 },
        pinned: false,
        viewer: None,
        literature: None,
        activity: Default::default(),
        last_activity: None,
        document: None,
        memo: None,
        error: None,
    }
}

fn fixture(profile: &Path, scene: &str, locale: Locale, window: &mut Window, cx: &mut Context<Client>) -> Client {
    let mut client = Client::disconnected("127.0.0.1:1".parse().unwrap(), locale, profile, window, cx);
    let conversation = tab(EditorTabTarget::Conversation { thread_id: THREAD.into() });
    client.ensure_draft(THREAD, window, cx);
    client.selected = Some(THREAD.into());
    client.selected_opening = Some(conversation.opening.clone());
    client.tabs.push(conversation);
    client.active_tab = Some(0);
    let (question, answer, draft) = if locale == Locale::JAPANESE {
        ("庭園の朝を比べたい。", "夜明けには霧が出て、昼には屋根が乾いていたよ。", "昼の記録も見比べたい")
    } else {
        (
            "How did the garden change?",
            "The morning mist lifted and the roof dried by noon.",
            "Compare the noon observation",
        )
    };
    let mut transcript = Transcript::default();
    transcript.lines.push(Line {
        cursor: 1,
        role: Role::User,
        text: question.into(),
        result_id: None,
        attachments: Vec::new(),
    });
    transcript.apply(Event {
        cursor: 2,
        body: EventBody::ReplyDelta { text: answer.into(), document_edit: None },
    });
    client.reset_history_scroll(transcript.lines.len());
    client.transcript = Some(transcript);
    client.drafts[THREAD].input.update(cx, |input, cx| input.set_value(draft, window, cx));
    let name = match scene {
        "pdf" => "garden.pdf",
        "study" => "garden.study.md",
        "right" | "main" => "garden.slides.json",
        _ => unreachable!(),
    };
    let file = DocumentFile {
        id: "fixture".into(),
        locator: DocumentLocator {
            toryo_id: "desk".into(),
            root_id: "project".into(),
            relative_path: name.into(),
        },
    };
    if file.opens_in_reader() {
        let mut document = tab(EditorTabTarget::Document { document_id: file.id.clone() });
        document.document = Some(Document {
            id: file.id.clone(),
            locator: file.locator.clone(),
            display_name: name.into(),
            parent: None,
        });
        document.viewer = Some(cx.new(|cx| Viewer::dock_fixture(file, locale, window, cx)));
        client.tabs.push(document);
        client.focus_tab(1, window, cx);
    } else {
        let pane = if scene == "right" { Pane::Right } else { Pane::Main };
        client.files_panes.install_dock_fixture(pane, file.clone(), locale, window, cx);
        // Use the normal chat link route for a deck already loaded in Files.
        client.preview_chat_file(file, window, cx).unwrap();
    }
    client
}

#[cfg(feature = "study-window-check")]
pub(crate) fn capture(png: PathBuf, scene: String) -> anyhow::Result<()> {
    use crate::rich_document::study_window_check::{capture_window, Frame};
    use anyhow::{ensure, Context as _};
    ensure!(matches!(scene.as_str(), "pdf" | "study" | "main" | "right"), "Expected pdf, study, main or right");
    let layout = std::env::var("FUZUKUE_SHOT_DOCK_LAYOUT").unwrap_or_else(|_| "below".into());
    let target = match layout.as_str() {
        "side" => Layout::Side,
        "only" => Layout::Only,
        "input" | "below" => Layout::Below,
        "original" => Layout::Original,
        _ => anyhow::bail!("Expected original, side, below, input or only"),
    };
    let narrow = std::env::var_os("FUZUKUE_SHOT_DOCUMENT_NARROW").is_some();
    let locale = std::env::var("FUZUKUE_HARNESS_LANG")
        .ok()
        .as_deref()
        .and_then(Locale::supported)
        .unwrap_or(Locale::JAPANESE);
    let profile = tempfile::tempdir()?;
    let path = profile.path().to_owned();
    let mut settled = 0;
    capture_window(
        png,
        move |window, cx| {
            let mut client = fixture(&path, &scene, locale, window, cx);
            client.dock.prefs.choose(target);
            client.dock.prefs.input_only = layout == "input";
            client
        },
        move |view, window, cx| {
            if narrow && window.viewport_size().width > px(420.) {
                window.resize(size(px(420.), px(780.)));
                return Ok(Frame::Wait);
            }
            let client = view.read(cx);
            let surface = client.displayed_document(cx).context("Missing active document")?;
            ensure!(client.selected.as_deref() == Some(THREAD), "Lost conversation");
            if !surface.viewer.read(cx).dock_ready(window, cx) {
                return Ok(Frame::Wait);
            }
            if std::env::var_os("FUZUKUE_SHOT_SELECTION_CONTEXT").is_some() && settled == 0 {
                view.update(cx, |client, cx| client.pin_selection(THREAD, cx));
                ensure!(view.read(cx).drafts[THREAD].selection.is_some(), "Could not pin fixture");
                settled += 1;
                return Ok(Frame::Wait);
            }
            settled += 1;
            if settled < 3 {
                window.refresh();
                return Ok(Frame::Wait);
            }
            if client.dock.full_width && !client.dock.input_only {
                let viewport = client.scroll.viewport_bounds();
                let history = viewport.size;
                let reply = client.scroll.bounds_for_item(1).context("Missing reply")?;
                ensure!(
                    history.width > px(if narrow { 380. } else { 620. })
                        && reply.size.height > px(0.)
                        && reply.top() >= viewport.top()
                        && reply.bottom() <= viewport.bottom(),
                    "Reply {reply:?} clipped in {viewport:?}"
                );
                println!("History {history:?}, reply {reply:?}, workspace height {:?}", client.dock.height);
            }
            Ok(Frame::Here)
        },
    )
}

#[cfg(all(test, debug_assertions))]
mod interaction {
    use super::*;
    use gpui_kit::{point, EntityInputHandler, TestAppContext, VisualTestContext};

    fn settle(ui: &mut VisualTestContext) {
        for _ in 0..3 {
            ui.run_until_parked();
            ui.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
            });
        }
        ui.run_until_parked();
    }

    fn click(ui: &mut VisualTestContext, id: &'static str) {
        let point = ui.debug_bounds(id).unwrap_or_else(|| panic!("Missing {id}")).center();
        ui.simulate_click(point, Default::default());
        settle(ui);
    }

    fn open(scene: &str, profile: &Path) -> anyhow::Result<(TestAppContext, Entity<Client>, VisualTestContext)> {
        let app = TestAppContext::single();
        let (handle, view) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |window, cx| {
                let locale = if scene == "main" { Locale::supported("en").unwrap() } else { Locale::JAPANESE };
                cx.new(|cx| fixture(profile, scene, locale, window, cx))
            })
        })?;
        app.simulate_window_resize(handle, size(px(1200.), px(780.)));
        let mut ui = VisualTestContext::from_window(handle, &app);
        settle(&mut ui);
        Ok((app, view, ui))
    }

    #[test]
    fn pdf_reply_fits_above_composer_across_layouts() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("pdf", dir.path())?;
        let scroll = app.read(|cx| view.read(cx).scroll.clone());
        let check = |ui: &mut VisualTestContext, height: f32| {
            let history = scroll.viewport_bounds();
            let reply = ui.debug_bounds("reply-body-1").expect("missing reply");
            let composer = ui.debug_bounds("chat-composer").unwrap();
            assert!(
                reply.size.height > px(0.) && reply.size.width > px(0.) && history.intersect(&reply) == reply,
                "{reply:?} in {history:?}"
            );
            assert!(
                history.bottom() <= composer.top() && composer.bottom() <= px(height),
                "{history:?} {composer:?}"
            );
        };
        click(&mut ui, "document-dock-below");
        check(&mut ui, 780.);
        // Existing profiles can still have the old 244 px preference.
        view.update(&mut ui, |client, cx| {
            client.dock.prefs.height = 244.;
            cx.notify();
        });
        settle(&mut ui);
        check(&mut ui, 780.);
        click(&mut ui, "selection-add");
        for (width, height) in [(420., 780.), (420., 720.), (1200., 780.)] {
            ui.simulate_resize(size(px(width), px(height)));
            settle(&mut ui);
            check(&mut ui, height);
            let work = ui.debug_bounds("document-dock-work").unwrap();
            assert!(work.size.height >= MIN_DOCUMENT && work.bottom() < scroll.viewport_bounds().top());
            let remove = ui.debug_bounds("selection-remove").unwrap();
            assert!(remove.right() <= px(width) && remove.bottom() <= px(height));
        }
        click(&mut ui, "document-dock-side");
        check(&mut ui, 780.);
        Ok(())
    }

    #[test]
    fn pdf_long_reply_follows_the_end_until_the_reader_scrolls_up() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("pdf", dir.path())?;
        click(&mut ui, "document-dock-below");
        let scroll = app.read(|cx| view.read(cx).scroll.clone());
        let append = |ui: &mut VisualTestContext, cursor, text| {
            view.update(ui, |client, cx| {
                client.apply_transcript_event(Event {
                    cursor,
                    body: EventBody::ReplyDelta { text, document_edit: None },
                });
                cx.notify();
            });
            settle(ui);
        };
        let wheel = |ui: &mut VisualTestContext, delta| {
            ui.simulate_event(gpui_kit::ScrollEvent {
                position: scroll.viewport_bounds().center(),
                delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(delta))),
                ..Default::default()
            });
            settle(ui);
        };
        let check_end = |ui: &mut VisualTestContext| {
            let history = scroll.viewport_bounds();
            let reply = ui.debug_bounds("reply-body-1").unwrap();
            assert!(scroll.is_following_tail() && reply.top() < history.top());
            assert!(
                reply.bottom() <= history.bottom() && reply.bottom() > history.top() + px(24.),
                "{reply:?} in {history:?}"
            );
            assert!(history.bottom() <= ui.debug_bounds("chat-composer").unwrap().top());
        };
        append(&mut ui, 3, "\n\n霧が晴れたあとの庭園の記録。".repeat(30));
        check_end(&mut ui);
        ui.simulate_resize(size(px(420.), px(780.)));
        settle(&mut ui);
        check_end(&mut ui);

        wheel(&mut ui, 160.);
        let reading = scroll.logical_scroll_top();
        assert!(!scroll.is_following_tail());
        assert!(ui.debug_bounds("reply-body-1").unwrap().bottom() > scroll.viewport_bounds().bottom());
        ui.simulate_resize(size(px(420.), px(720.)));
        settle(&mut ui);
        assert_eq!(scroll.logical_scroll_top(), reading);
        append(&mut ui, 4, "\n\n観察記録の末尾。".into());
        assert_eq!(scroll.logical_scroll_top(), reading);
        wheel(&mut ui, -10000.);
        check_end(&mut ui);
        Ok(())
    }

    #[test]
    fn document_tabs_and_both_files_panes_keep_one_view_and_thread() -> anyhow::Result<()> {
        for scene in ["study", "pdf", "right", "main"] {
            let dir = tempfile::tempdir()?;
            let (app, view, mut ui) = open(scene, dir.path())?;
            let (viewer, draft, opening) = app.read(|cx| {
                let client = view.read(cx);
                let surface = client.displayed_document(cx).unwrap();
                assert_eq!(surface.pane == Some(Pane::Main), scene == "main");
                assert_eq!(surface.pane == Some(Pane::Right), scene == "right");
                assert_eq!(client.dock.chat_visible, scene == "right");
                (surface.viewer, client.drafts[THREAD].input.clone(), client.selected_opening.clone())
            });
            click(&mut ui, "document-dock-below");
            let work = ui.debug_bounds("document-dock-work").unwrap();
            let chat = ui.debug_bounds("document-dock-chat").unwrap();
            let composer = ui.debug_bounds("chat-composer").unwrap();
            assert!(work.size.width > px(900.) && work.bottom() < chat.top(), "{scene}: {work:?} {chat:?}");
            assert_eq!(work.size.width, chat.size.width);
            assert_eq!(chat.size.width, composer.size.width);
            let start = ui.debug_bounds("document-dock-divider").unwrap().center();
            let end = start - point(px(0.), px(40.));
            ui.simulate_mouse_down(start, MouseButton::Left, Default::default());
            ui.simulate_mouse_move(end, MouseButton::Left, Default::default());
            ui.simulate_mouse_up(end, MouseButton::Left, Default::default());
            settle(&mut ui);
            let resized = ui.debug_bounds("document-dock-chat").unwrap().size.height;
            assert_eq!(resized, chat.size.height + px(40.));
            assert_eq!(Preferences::load(&dir.path().join("document-dock.json")).height, f32::from(resized));
            click(&mut ui, "document-dock-history");
            assert!(ui.debug_bounds("history").is_none());
            assert!(ui.debug_bounds("chat-composer").is_some());
            click(&mut ui, "document-dock-only");
            assert!(ui.debug_bounds("chat-composer").is_none());
            click(&mut ui, "document-dock-restore");
            click(&mut ui, "document-dock-history");
            assert_eq!(ui.debug_bounds("document-dock-chat").unwrap().size.height, resized);
            click(&mut ui, "document-dock-side");
            assert!(
                ui.debug_bounds("chat-composer").unwrap().right()
                    <= ui.debug_bounds("document-dock-work").unwrap().left()
            );
            view.update(&mut ui, |client, cx| client.select_right_area(Some(RightArea::Progress), cx));
            settle(&mut ui);
            assert!(ui.debug_bounds("document-dock-chat").is_some());
            view.update(&mut ui, |client, cx| client.select_right_area(None, cx));
            settle(&mut ui);
            app.read(|cx| {
                let client = view.read(cx);
                assert_eq!(client.displayed_document(cx).unwrap().viewer, viewer);
                assert_eq!(client.selected_opening, opening);
                assert_eq!(client.drafts[THREAD].input, draft);
                assert_eq!(
                    draft.read(cx).value().as_ref(),
                    if scene == "main" {
                        "Compare the noon observation"
                    } else {
                        "昼の記録も見比べたい"
                    }
                );
                assert_eq!(client.transcript.as_ref().unwrap().lines.len(), 2);
                assert_eq!(client.scroll.item_count(), 2);
            });
        }
        Ok(())
    }

    #[test]
    fn selection_context_text_uses_utf8_bytes_of_the_actual_editor() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (_app, view, mut ui) = open("study", dir.path())?;
        ui.update(|window, cx| {
            let viewer = view.read(cx).displayed_document(cx).unwrap().viewer;
            viewer.update(cx, |v, cx| v.check_selection_context_text(window, cx));
        });
        Ok(())
    }

    #[test]
    fn selection_context_item_stays_with_draft_until_removed() -> anyhow::Result<()> {
        use fuzukue_server_protocol::source_reference::SourceLocator;
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("right", dir.path())?;
        click(&mut ui, "document-dock-below");
        click(&mut ui, "slides-object-0");
        click(&mut ui, "selection-add");
        let pinned = app.read(|cx| view.read(cx).drafts[THREAD].selection.clone().unwrap());
        assert!(
            matches!(pinned.reference.locator(),SourceLocator::Slide { id, item:Some(item) }
            if id=="observations" && item=="difference")
        );
        click(&mut ui, "slides-object-1");
        click(&mut ui, "document-dock-history");
        let handle = ui.update(|window, _| window.window_handle());
        app.simulate_window_resize(handle, size(px(420.), px(780.)));
        settle(&mut ui);
        let remove = ui.debug_bounds("selection-remove").unwrap();
        assert!(remove.right() <= px(420.) && remove.bottom() <= px(780.));
        assert!(ui.debug_bounds("selection-target").unwrap().size.width > px(90.));
        ui.update(|window, cx| {
            view.update(cx, |client, cx| {
                client.ensure_draft("other", window, cx);
                assert!(client.drafts["other"].selection.is_none());
                assert!(client.drafts[THREAD].selection.as_ref() == Some(&pinned));
                let transcript = client.transcript.as_mut().unwrap();
                transcript.active = true;
                assert!(!client.composer_action(&client.drafts[THREAD], cx).can_submit());
                client.transcript.as_mut().unwrap().active = false;
            })
        });
        click(&mut ui, "selection-remove");
        assert!(app.read(|cx| view.read(cx).drafts[THREAD].selection.is_none()));
        Ok(())
    }

    #[test]
    fn selection_context_late_ack_keeps_a_changed_draft() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("main", dir.path())?;
        click(&mut ui, "document-dock-below");
        click(&mut ui, "selection-add");
        let original = app.read(|cx| view.read(cx).drafts[THREAD].selection.clone().unwrap());
        ui.update(|window, cx| {
            view.update(cx, |client, cx| {
                let draft = client.drafts.get_mut(THREAD).unwrap();
                let text = draft.input.read(cx).value().to_string();
                let mut post = crate::Post::prepare(None, text.clone(), vec![], Some(original));
                post.sending = false;
                let id = post.id.clone();
                draft.post = Some(post);
                draft.selection = None;
                client.confirm_post(THREAD, &id, window, cx);
                let draft = &client.drafts[THREAD];
                assert_eq!(draft.input.read(cx).value().as_ref(), text.as_str());
                assert!(draft.post.is_none() && draft.selection.is_none());
            })
        });
        Ok(())
    }

    #[test]
    fn selection_context_edited_deck_cannot_fall_back_to_saved_page() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("right", dir.path())?;
        click(&mut ui, "document-dock-below");
        click(&mut ui, "slides-object-0");
        ui.simulate_keystrokes("cmd-d");
        settle(&mut ui);
        click(&mut ui, "selection-add");
        app.read(|cx| {
            let client = view.read(cx);
            assert!(client.drafts[THREAD].selection.is_none());
            assert_eq!(
                client.drafts[THREAD].error.as_deref(),
                Some(client.locale.text("selection-unsaved"))
            );
        });
        Ok(())
    }

    #[test]
    fn selection_context_study_section_and_pdf_use_real_viewer_state() -> anyhow::Result<()> {
        use fuzukue_server_protocol::source_reference::SourceLocator;
        for scene in ["study", "pdf"] {
            let dir = tempfile::tempdir()?;
            let (_app, view, mut ui) = open(scene, dir.path())?;
            click(&mut ui, "document-dock-below");
            ui.update(|_, cx| {
                let viewer = view.read(cx).displayed_document(cx).unwrap().viewer;
                viewer.update(cx, |v, cx| v.select_fixture_location(cx));
            });
            settle(&mut ui);
            click(&mut ui, "selection-add");
            ui.update(|_, cx| {
                let selection = &view.read(cx).drafts[THREAD].selection.as_ref().unwrap().reference;
                match selection.locator() {
                    SourceLocator::Section { id } => assert_eq!(id, "noon"),
                    SourceLocator::PdfPage {
                        page,
                        region: Some(region),
                        ..
                    } => {
                        assert_eq!(page.get(), 2);
                        assert_eq!(f32::from(region.left), 0.25);
                    }
                    _ => panic!("wrong viewer selection"),
                }
            });
        }
        Ok(())
    }

    #[test]
    fn slide_selection_and_undo_survive_moving_the_right_editor() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (_app, _view, mut ui) = open("right", dir.path())?;
        click(&mut ui, "document-dock-below");
        click(&mut ui, "slides-object-0");
        ui.simulate_keystrokes("cmd-d");
        settle(&mut ui);
        assert!(ui.debug_bounds("slides-grip-4").is_some());
        click(&mut ui, "document-dock-side");
        click(&mut ui, "document-dock-only");
        click(&mut ui, "document-dock-restore");
        click(&mut ui, "document-dock-below");
        assert!(ui.debug_bounds("slides-grip-4").is_some());
        ui.simulate_keystrokes("cmd-z");
        settle(&mut ui);
        assert!(ui.debug_bounds("slides-object-4").is_none());
        assert!(ui.debug_bounds("slides-object-0").is_some());
        Ok(())
    }

    #[test]
    fn selection_context_and_unsaved_slides_survive_switching_folder_tabs() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("main", dir.path())?;
        click(&mut ui, "document-dock-below");
        click(&mut ui, "slides-object-0");
        click(&mut ui, "selection-add");
        ui.simulate_keystrokes("cmd-d");
        settle(&mut ui);
        assert!(ui.debug_bounds("slides-grip-4").is_some());
        let locale = Locale::supported("en").unwrap();
        let (first, second, pinned) = ui.update(|window, cx| {
            view.update(cx, |client, cx| {
                let first = client.files_panes.active.unwrap();
                let pinned = client.drafts[THREAD].selection.clone().unwrap();
                let other = DocumentFile {
                    id: "second".into(),
                    locator: DocumentLocator {
                        toryo_id: "desk".into(),
                        root_id: "project".into(),
                        relative_path: "other.slides.json".into(),
                    },
                };
                client.files_panes.install_dock_fixture(Pane::Main, other.clone(), locale, window, cx);
                client.preview_chat_file(other, window, cx).unwrap();
                let second = client.files_panes.active.unwrap();
                assert_ne!(first, second);
                assert!(client.files_panes.slide_draft(cx));
                (first, second, pinned)
            })
        });
        settle(&mut ui);
        assert!(ui.debug_bounds("slides-grip-4").is_none());
        ui.update(|window, cx| {
            view.update(cx, |client, cx| client.close_files(first, window, cx));
        });
        settle(&mut ui);
        assert!(app.has_pending_prompt());
        app.simulate_prompt_answer(locale.text("slides-stay"));
        settle(&mut ui);
        ui.update(|window, cx| {
            view.update(cx, |client, cx| {
                assert_eq!(client.files_panes.active, Some(first));
                assert_eq!(client.files_panes.tabs.len(), 2);
                // Both imported decks are unsaved personal copies.
                client.close_files(second, window, cx);
                assert_eq!(client.files_panes.active, Some(second));
            });
        });
        settle(&mut ui);
        assert!(app.has_pending_prompt());
        app.simulate_prompt_answer(locale.text("slides-stay"));
        settle(&mut ui);
        ui.update(|window, cx| {
            view.update(cx, |client, cx| {
                client.activate_files(first, window, cx);
                assert_eq!(client.files_panes.tabs.len(), 2);
                assert_eq!(client.selected.as_deref(), Some(THREAD));
                assert!(client.drafts[THREAD].selection.as_ref() == Some(&pinned));
            });
        });
        settle(&mut ui);
        assert!(ui.debug_bounds("slides-grip-4").is_some());
        Ok(())
    }

    #[test]
    fn narrow_editor_keeps_canvas_and_history_position() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("main", dir.path())?;
        click(&mut ui, "document-dock-side");
        let handle = ui.update(|window, _| window.window_handle());
        let draft = app.read(|cx| view.read(cx).drafts[THREAD].input.clone());
        let long = "Observation\n".repeat(12);
        ui.update(|window, cx| {
            draft.update(cx, |state, cx| state.set_value(long.clone(), window, cx));
        });
        view.update(&mut ui, |client, cx| {
            let lines = &mut client.transcript.as_mut().unwrap().lines;
            for cursor in 3..=42 {
                lines.push(Line {
                    cursor,
                    role: Role::User,
                    text: format!("Observation {cursor}"),
                    result_id: None,
                    attachments: Vec::new(),
                });
            }
            client.scroll.reset(lines.len());
            client.scroll.scroll_to(gpui_kit::ListOffset { item_ix: 12, offset_in_item: px(0.) });
            cx.notify();
        });
        settle(&mut ui);
        app.simulate_window_resize(handle, size(px(420.), px(780.)));
        settle(&mut ui);
        let canvas = ui.debug_bounds("slides-canvas").unwrap();
        let work = ui.debug_bounds("document-dock-work").unwrap();
        assert!(canvas.size.width > px(100.) && canvas.bottom() <= work.bottom(), "{canvas:?} {work:?}");
        assert_eq!(work.size.width, px(420.));
        assert!(ui.debug_bounds("history").unwrap().size.height > px(0.));
        assert!(ui.debug_bounds("chat-composer").unwrap().bottom() <= px(780.));
        click(&mut ui, "document-dock-history");
        click(&mut ui, "document-dock-only");
        click(&mut ui, "document-dock-restore");
        click(&mut ui, "document-dock-history");
        assert_eq!(app.read(|cx| view.read(cx).scroll.logical_scroll_top().item_ix), 12);
        app.simulate_window_resize(handle, size(px(1200.), px(780.)));
        settle(&mut ui);
        assert!(ui.debug_bounds("document-dock-divider").is_none());
        assert_eq!(app.read(|cx| draft.read(cx).value().to_string()), long);
        assert_eq!(app.read(|cx| view.read(cx).scroll.logical_scroll_top().item_ix), 12);
        Ok(())
    }

    #[test]
    fn composer_focus_ime_selection_and_undo_survive_layout_changes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, view, mut ui) = open("right", dir.path())?;
        let input = app.read(|cx| view.read(cx).drafts[THREAD].input.clone());
        click(&mut ui, "document-dock-below");
        ui.update(|window, cx| {
            input.read(cx).focus_handle(cx).focus(window, cx);
            input.update(cx, |state, cx| {
                state.set_value("Garden", window, cx);
                state.set_selected_range(0..6, cx);
                state.replace_and_mark_text_in_range(None, "にわ", Some(2..2), window, cx);
            });
        });
        settle(&mut ui);
        click(&mut ui, "document-dock-side");
        click(&mut ui, "document-dock-below");
        click(&mut ui, "work-toggle");
        click(&mut ui, "work-close");
        click(&mut ui, "document-dock-only");
        ui.update(|window, cx| {
            assert!(view.read(cx).dock.chat_visible);
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            assert!(crate::composing(&input, window, cx));
            input.update(cx, |state, cx| {
                state.replace_text_in_range(None, "庭園", window, cx);
                state.set_selected_range(0..3, cx);
            });
        });
        click(&mut ui, "document-dock-history");
        click(&mut ui, "document-dock-only");
        click(&mut ui, "document-dock-restore");
        ui.update(|window, cx| {
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(input.read(cx).selected_range(), 0..3);
            assert_eq!(input.read(cx).value().as_ref(), "庭園");
        });
        ui.simulate_keystrokes("cmd-z");
        assert_ne!(app.read(|cx| input.read(cx).value().to_string()), "庭園");
        ui.simulate_keystrokes("cmd-shift-z");
        assert_eq!(app.read(|cx| input.read(cx).value().to_string()), "庭園");
        Ok(())
    }
}
