use super::{
    tests::{with_study_app, FIXTURE},
    *,
};

#[test]
fn study_reader_modes_resize_native_panes_and_restore_hidden_state() {
    with_study_app(|cx| {
        for width in [1440., 420.] {
            let translation = (1..=30)
                .map(|i| {
                    let paragraph = format!("Synthetic paragraph {i}");
                    if i <= 4 {
                        format!(
                            "{paragraph}. {}",
                            "The garden changes through the day. ".repeat(7)
                        )
                    } else {
                        paragraph
                    }
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let fixture = FIXTURE.replacen(
                r#""夜明けに霧が庭を覆った。\n\n日の出とともに霧が晴れた。""#,
                &serde_json::to_string(&translation).unwrap(),
                1,
            );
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
                        Viewer::from_source("garden.study.md".into(), px(0.), fixture.clone())
                    })
                },
            )
            .unwrap();
            handle
                .update(cx, |_, window, cx| {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("study.json");
                    view.update(cx, |viewer, cx| {
                        let state = viewer.study.as_mut().unwrap();
                        state.path = Some(path.clone());
                        state.progress.memos.insert("dawn".into(), "draft".into());
                        state.progress.split = 1;
                        state.progress.swapped = true;
                        state.progress.independent = true;
                        state.progress.hide_terms = true;
                        state.progress.size = 1;
                        state.load_paragraphs();
                        state.switch_tab(Tab::Translation);
                        state.navigate(Side::Commentary, 1);
                        state.progress.commentary_top = Some(4);
                        state.restore_text_scroll();
                        state.definition = Some(0);
                        viewer.toggle_study_memo(window, cx);
                    });
                    window.draw(cx).clear(cx);
                    let state = view.read(cx).study.as_ref().unwrap();
                    assert_eq!(state.progress.mode, Mode::Compare);
                    let paired = state.commentary.scroll.bounds();
                    let original = state.original.scroll.bounds();
                    let commentary = state.commentary.scroll.clone();
                    assert_eq!(commentary.logical_scroll_top(), (4, px(0.)));
                    let row = commentary.bounds_for_item(4).unwrap();
                    let before_scroll = commentary.offset();
                    window.dispatch_event(
                        gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                            position: paired.center(),
                            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                                px(0.),
                                -row.size.height / 4.,
                            )),
                            ..Default::default()
                        }),
                        cx,
                    );
                    window.draw(cx).clear(cx);
                    let scroll = commentary.offset();
                    let anchor = commentary.logical_scroll_top();
                    assert!(scroll.y < px(0.));
                    assert!(scroll.y < before_scroll.y);
                    assert_eq!(anchor.0, 4);
                    assert!(anchor.1 < px(0.));
                    if width > 860. {
                        assert!(paired.right() <= original.left());
                    } else {
                        assert!(paired.bottom() <= original.top());
                    }
                    let state = view.read(cx).study.as_ref().unwrap();
                    let focus = state.mode_focus.clone().unwrap();
                    let memo = state.memo.clone().unwrap();
                    assert!(memo.focus_handle(cx).is_focused(window));

                    // A mode action can move focus away from a pane it removes.
                    view.update(cx, |viewer, cx| {
                        viewer.set_study_mode(Mode::Pdf, window, cx)
                    });
                    window.draw(cx).clear(cx);
                    assert!(focus[Mode::Pdf.index()].is_focused(window));
                    assert_eq!(view.read(cx).study.as_ref().unwrap().pdf_path(), None);
                    assert!(view.read(cx).study_pdf.is_none());
                    window.focus_next(cx);
                    assert!(focus[Mode::Material.index()].is_focused(window));
                    press_study_button(window, cx, "space");
                    let state = view.read(cx).study.as_ref().unwrap();
                    assert_eq!(state.progress.mode, Mode::Material);
                    let single = state.commentary.scroll.bounds();
                    if width > 860. {
                        assert!(single.size.width > paired.size.width);
                        assert_ne!(state.commentary.scroll.offset(), scroll);
                    } else {
                        assert!(single.size.height > paired.size.height);
                    }
                    assert_eq!(state.commentary.scroll.logical_scroll_top(), anchor);
                    assert_eq!(state.original.scroll.bounds(), original);

                    window.focus_next(cx);
                    assert!(focus[Mode::Compare.index()].is_focused(window));
                    press_study_button(window, cx, "enter");
                    assert_eq!(commentary.offset(), scroll);
                    view.update(cx, |viewer, cx| {
                        assert!(!viewer.return_to_study_section("removed", cx));
                        assert!(viewer.return_to_study_section("dawn", cx));
                    });
                    window.draw(cx).clear(cx);
                    let state = view.read(cx).study.as_ref().unwrap();
                    assert_eq!(state.progress.mode, Mode::Compare);
                    assert_eq!(state.commentary.scroll.bounds(), paired);
                    assert_eq!(state.commentary.scroll.offset(), scroll);
                    assert_eq!(state.progress.tab, Tab::Translation);
                    assert_eq!(state.progress.commentary, 1);
                    assert_eq!(state.progress.commentary_top, Some(4));
                    assert_eq!(state.definition, Some(0));
                    assert_eq!(state.memo.as_ref(), Some(&memo));
                    assert_eq!(&*memo.read(cx).value(), "draft");

                    let reopened = State::new(study_reader::parse(&fixture).unwrap(), Some(path));
                    assert_eq!(reopened.current().id, "dawn");
                    assert_eq!(reopened.progress.mode, Mode::Compare);
                    assert_eq!(reopened.progress.tab, Tab::Translation);
                    assert_eq!(reopened.progress.commentary, 1);
                    assert_eq!(reopened.progress.commentary_top, Some(4));
                    assert_eq!(reopened.commentary.paragraphs.len(), 30);
                    assert_eq!(reopened.progress.memos["dawn"], "draft");
                    assert!(reopened.progress.independent && reopened.progress.hide_terms);
                    assert!(reopened.progress.swapped);
                    assert_eq!(reopened.progress.split, 1);
                    assert_eq!(reopened.progress.size, 1);
                    view.update(cx, |viewer, cx| {
                        viewer.study = Some(reopened);
                        cx.notify();
                    });
                    window.draw(cx).clear(cx);
                    let state = view.read(cx).study.as_ref().unwrap();
                    assert_eq!(state.commentary.scroll.logical_scroll_top(), (4, px(0.)));
                })
                .unwrap();
        }
    });
}

fn press_study_button(window: &mut Window, cx: &mut gpui_kit::App, key: &'static str) {
    window.draw(cx).clear(cx);
    let keystroke = gpui_kit::Keystroke::parse(key).unwrap();
    window.dispatch_keystroke(keystroke.clone(), cx);
    window.dispatch_event(
        gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke }),
        cx,
    );
    window.draw(cx).clear(cx);
}
