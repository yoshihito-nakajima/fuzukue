//! Offline fixture shared by the macOS window check and GPUI interaction tests.
use super::*;
use crate::{
    document_content::DocumentFile,
    tabs::Tab,
    transcript::{Line, Role, Transcript},
};
use fuzukue_i18n::Locale;
use fuzukue_server_protocol::{Document, DocumentLocator, EditorTab, EditorTabTarget};
use gpui_kit::size;

const THREAD: &str = "garden";

fn tab(target: EditorTabTarget) -> Tab {
    Tab {
        opening: EditorTab { target, generation: 1 },
        pinned: false,
        viewer: None,
        literature: None,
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
    for (role, text) in [(Role::User, question), (Role::Reply, answer)] {
        transcript.lines.push(Line {
            cursor: transcript.lines.len() as u64 + 1,
            role,
            text: text.into(),
            result_id: None,
            attachments: Vec::new(),
        });
    }
    client.scroll.reset(transcript.lines.len());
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
            settled += 1;
            if settled < 3 {
                window.refresh();
                return Ok(Frame::Wait);
            }
            if client.dock.full_width && !client.dock.input_only {
                let history = client.scroll.viewport_bounds().size;
                ensure!(
                    history.width > px(if narrow { 380. } else { 620. }) && history.height > px(0.),
                    "Invalid history bounds {history:?}"
                );
                println!("History {history:?}, workspace height {:?}", client.dock.height);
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
