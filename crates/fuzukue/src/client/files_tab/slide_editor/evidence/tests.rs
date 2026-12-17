use super::*;
use fuzukue_reading::deck::Item;

fn fixture() -> Result<Loaded> {
    Loaded::from_bytes("blue-bay.slides.json", FIXTURE.into())
}

#[test]
fn slide_editor_evidence_bindings_follow_items_and_reject_invalid_edits() -> Result<()> {
    use Action::*;
    let mut model = fixture()?.0;
    assert_eq!(model.deck().slides.len(), 2);
    let book = |m: &Model| {
        m.book.as_ref().unwrap().links[m.page]
            .iter()
            .map(|l| l.item)
            .collect::<Vec<_>>()
    };
    assert_eq!(book(&model), vec![0, 1]);
    let image = model.book.as_ref().unwrap().figures["chart"].clone();
    let mut invalid = Item::new("invalid", "text", [0., 0., 100., 32.]);
    invalid
        .extra
        .insert("evidence_sections".into(), serde_json::json!(["invalid"]));
    assert!(model.insert(invalid).is_err());
    assert_eq!(book(&model), vec![0, 1]);
    model.select(0, false);
    model.apply(CopyObjects)?;
    model.apply(Front)?;
    assert_eq!(book(&model), vec![0, 3]);
    model.apply(Delete)?;
    assert_eq!(book(&model), vec![0]);
    model.apply(Undo)?;
    assert_eq!(book(&model), vec![0, 3]);
    model.apply(Redo)?;
    model.apply(Go(1))?;
    assert_eq!(book(&model), vec![0, 1, 2, 3]); // legacy fallback
    model.paste(|_| Ok(()))?;
    let s = model.slide();
    let data = &model.book.as_ref().unwrap().data;
    assert_eq!(data.for_item(s, &s.items[0])[0].id, "method");
    assert_eq!(
        data.for_item(s, &s.items[4])
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["chart", "method"]
    );
    model.apply(Duplicate)?;
    model.apply(Shift(-2))?;
    assert_eq!(book(&model), vec![0, 1, 2, 3, 4]);
    model.apply(Remove)?;
    assert_eq!(book(&model), vec![0]);
    assert!(Arc::ptr_eq(
        &image,
        &model.book.as_ref().unwrap().figures["chart"]
    ));
    let mut bad = model.deck().clone();
    bad.extra.get_mut("evidence_study").unwrap()["sections"][0]["source"]["pdf"] =
        "private.pdf".into();
    assert!(Loaded::new(bad, None).is_err());
    let mut bad = model.deck().clone();
    bad.extra.get_mut("evidence_study").unwrap()["sections"][2]["translation"] = "forbidden".into();
    assert!(Loaded::new(bad, None).is_err());
    assert!(Model::new(blank(Locale::JAPANESE), true)?.book.is_none());
    Ok(())
}

#[test]
fn slide_editor_evidence_rights_and_bilingual_missing_fields() -> Result<()> {
    let loaded = fixture()?;
    let data = &loaded.0.book.as_ref().unwrap().data;
    for lang in ["ja", "en"] {
        let locale = Locale::supported(lang).unwrap();
        let article = |id: &str, tab| Article::new(data, data.section(id).unwrap(), tab, locale);
        let absent = locale.text("slides-evidence-absent");
        let restricted = locale.text("slides-evidence-restricted");
        assert_ne!(restricted, absent);
        assert_ne!(absent, "�");
        for tab in Tab::ALL {
            assert_ne!(tab.label(locale), "�");
            let chapter = article("chart", tab);
            let note = &data.section("chart").unwrap().notes;
            assert_eq!(
                chapter.blocks.iter().any(|(_, v)| v.contains(note)),
                tab == Tab::Explanation
            );
            assert!(chapter.locator.contains("p. 1"));
            assert!(chapter.url.starts_with("https://"));
        }
        assert_eq!(
            article("chart", Tab::Translation).blocks[0].1.as_ref(),
            data.section("chart").unwrap().translation
        );
        assert_eq!(
            article("chart", Tab::Original).blocks[1].1.as_ref(),
            "Both readings used the same datum."
        );
        let glossary = article("chart", Tab::Glossary);
        assert!(glossary.blocks[0].0.contains("water level"));
        assert_eq!(glossary.blocks[0].1.as_ref(), data.terms[0].definition);
        assert_eq!(
            article("method", Tab::Translation).blocks[0].1.as_ref(),
            absent
        );
        assert_eq!(
            article("method", Tab::Original).blocks[1].1.as_ref(),
            absent
        );
        assert_eq!(
            article("method", Tab::Explanation).blocks[1].1.as_ref(),
            absent
        );
        assert!(data.figure("peak").is_none());
        let restricted_original = article("peak", Tab::Original);
        assert!(restricted_original.url.is_empty());
        assert!(restricted_original
            .locator
            .contains(locale.text("slides-evidence-no-page")));
        assert_eq!(restricted_original.blocks[0].1.as_ref(), restricted);
        assert_eq!(restricted_original.blocks[1].1.as_ref(), restricted);
        assert_eq!(
            article("peak", Tab::Translation).blocks[0].1.as_ref(),
            restricted
        );
        assert_eq!(
            article("peak", Tab::Explanation).blocks[1].1.as_ref(),
            restricted
        );
    }
    Ok(())
}

#[cfg(all(target_os = "macos", debug_assertions))]
mod native {
    use super::*;
    use gpui_kit::{
        size, EntityInputHandler, Focusable, MouseButton, TestAppContext, VisualTestContext,
    };

    fn layout(visual: &mut VisualTestContext) {
        // Test windows have no frame loop. Deliver the editor width and
        // stage measurements, including the pass after a responsive reflow.
        for _ in 0..3 {
            visual.run_until_parked();
            visual.update(|w, cx| {
                w.draw(cx).clear(cx);
                w.simulate_next_frame(cx);
            });
        }
        visual.run_until_parked();
    }

    fn click(visual: &mut VisualTestContext, id: &'static str) {
        visual.run_until_parked();
        let bounds = visual
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"));
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    }

    #[test]
    fn selection_context_lesson_targets_the_visible_item_evidence() -> Result<()> {
        use fuzukue_server_protocol::{source_reference::SourceLocator, DocumentLocator};
        let app = TestAppContext::single();
        let loaded = fixture()?.with_source(DocumentFile {
            id: "fixture".into(),
            locator: DocumentLocator {
                toryo_id: "desk".into(),
                root_id: "project".into(),
                relative_path: "garden.slides.json".into(),
            },
        });
        let (handle, workspace) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|cx| Workspace::new(loaded, Locale::JAPANESE, cx))
            })
        })?;
        let mut visual = VisualTestContext::from_window(handle, &app);
        visual.update(|window, cx| {
            workspace.update(cx, |w, cx| {
                w.model.select(0, false);
                assert!(w.set_mode(Mode::Read, window, cx));
                assert!(matches!(w.chat_selection().unwrap().reference.locator(),
                    SourceLocator::Slide { id, item: None } if id == "observations"));
                w.open_evidence(Some(0), window, cx);
                let selection = w.chat_selection().unwrap();
                assert!(matches!(selection.reference.locator(), SourceLocator::Evidence {
                    id, on: Some(item), field: None
                } if id == "chart" && item.slide == "observations" && item.item == "difference"));
            });
        });
        Ok(())
    }

    #[test]
    fn slide_editor_evidence_keyboard_and_scrolled_draft_in_a_narrow_pane() -> Result<()> {
        let app = TestAppContext::single();
        let loaded = fixture()?;
        let (handle, workspace) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|cx| Workspace::new(loaded, Locale::supported("en").unwrap(), cx))
            })
        })?;
        app.simulate_window_resize(handle, size(px(420.), px(680.)));
        app.run_until_parked();
        let mut visual = VisualTestContext::from_window(handle, &app);
        layout(&mut visual);
        // Back, Material, Edit, Present, All evidence.
        visual.simulate_keystrokes("tab tab tab tab tab");
        let previous = visual.update(|w, cx| {
            w.draw(cx).clear(cx);
            w.focused(cx).unwrap()
        });
        visual.simulate_keystrokes("enter");
        visual.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
        });
        visual.run_until_parked();
        assert_eq!(
            app.read(|cx| workspace.read(cx).popup.as_ref().unwrap().ids.len()),
            3
        );
        for tab in Tab::ALL {
            let b = visual.debug_bounds(tab.key()).unwrap();
            assert!(b.left() >= px(0.) && b.right() <= px(420.), "{tab:?} {b:?}");
        }
        for direction in ["tab", "shift-tab"] {
            for _ in 0..14 {
                visual.simulate_keystrokes(direction);
                visual.update(|window, cx| {
                    let popup = workspace.read(cx).popup.as_ref().unwrap();
                    assert!(popup.focus.contains_focused(window, cx));
                });
            }
        }
        visual.simulate_keystrokes("escape");
        let input = visual.update(|window, cx| {
            assert!(previous.is_focused(window));
            workspace.update(cx, |v, cx| {
                v.start(Field::Notes, window, cx);
                v.test_input().unwrap()
            })
        });
        visual.update(|w, cx| {
            input.update(cx, |i, cx| {
                i.replace_text_in_range(None, &"潮位を記録\n".repeat(60), w, cx)
            });
            w.draw(cx).clear(cx);
            input.update(cx, |i, cx| {
                i.set_scroll_offset(gpui_kit::point(px(0.), -px(100.)), cx)
            });
            w.draw(cx).clear(cx);
        });
        let state = |cx: &App| {
            (
                input.read(cx).scroll_offset(),
                input.read(cx).selected_range(),
            )
        };
        let before = app.read(state);
        assert!(before.0.y < px(0.));
        click(&mut visual, "slides-evidence");
        click(&mut visual, "slides-evidence-close");
        assert_eq!(app.read(state), before);
        Ok(())
    }

    #[test]
    fn slide_editor_evidence_chat_reopens_into_edit_and_reads_two_answers() -> Result<()> {
        use super::super::super::tests::{chat_deck, isolated_files_tab};
        use crate::files_tab::{ChatFile, FilesPanes};
        let app = TestAppContext::single();
        let (handle, tab) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, isolated_files_tab)
        })?;
        app.simulate_window_resize(handle, size(px(1180.), px(820.)));
        let panes = FilesPanes {
            tabs: vec![tab.clone()],
            ..Default::default()
        };
        let file = chat_deck();
        let ChatFile::Slides(link) = ChatFile::from(file.clone()) else {
            panic!("expected slides")
        };
        app.update(|cx| {
            tab.update(cx, |tab, cx| {
                tab.load_slides(
                    async {
                        Ok(Some(Opened::import(
                            "blue-bay.slides.json",
                            FIXTURE.into(),
                        )?))
                    },
                    Some(file),
                    SlideOpen::Files {
                        mode: Mode::Read,
                        window: None,
                    },
                    cx,
                );
            })
        });
        app.run_until_parked();
        let mut visual = VisualTestContext::from_window(handle, &app);
        let workspace = visual.update(|w, cx| {
            let (_, viewer) = panes.open_deck(&link, cx).unwrap();
            viewer.update(cx, |v, cx| v.edit_open_slides(w, cx));
            tab.read(cx).slides.clone().unwrap()
        });
        layout(&mut visual);
        click(&mut visual, "slides-object-1");
        let original = app.read(|cx| workspace.read(cx).model.deck().clone());
        click(&mut visual, "slides-evidence-badge-0");
        app.read(|cx| {
            let w = workspace.read(cx);
            assert_eq!(w.mode(), Mode::Edit);
            let popup = w.popup.as_ref().unwrap();
            assert_eq!(popup.ids, ["chart", "method"]);
            assert_eq!(popup.id(), "chart");
            assert_eq!(popup.tab, Tab::Lesson);
            assert_eq!(w.model.selected, [1]);
            assert!(w.drag.is_none());
        });
        click(&mut visual, "slides-evidence-figure");
        let chart = visual.debug_bounds("slides-evidence-image").unwrap();
        let link = visual.debug_bounds("slides-evidence-url").unwrap();
        assert!(
            chart.size.width >= px(380.)
                && link.left() >= chart.right()
                && link.bottom() <= px(820.),
            "{chart:?} {link:?}"
        );
        click(&mut visual, "slides-evidence-in");
        assert!(
            visual
                .debug_bounds("slides-evidence-image")
                .unwrap()
                .size
                .width
                > chart.size.width
        );
        click(&mut visual, "slides-evidence-in");
        click(&mut visual, "slides-evidence-in");
        visual.simulate_keystrokes("right pagedown cmd-d cmd-z cmd-s delete");
        app.read(|cx| {
            let w = workspace.read(cx);
            assert_eq!(w.model.deck(), &original);
            assert!(!w.busy);
            let p = w.popup.as_ref().unwrap();
            let pan = p.scroll.max_offset();
            assert!(pan.x > px(0.) && pan.y > px(0.), "{pan:?}");
            assert!(p.scroll.offset().y < px(0.));
            assert!(p.scroll.offset().x < px(0.), "zoom must pan horizontally");
        });
        click(&mut visual, "slides-evidence-original");
        click(&mut visual, "slides-evidence-next");
        app.read(|cx| {
            let p = workspace.read(cx).popup.as_ref().unwrap();
            assert_eq!(p.id(), "method");
            assert_eq!(p.position.as_ref(), "2 / 2");
            assert_eq!(p.tab, Tab::Original);
            assert_eq!(p.scroll.offset(), Default::default());
        });
        click(&mut visual, "slides-mode-present");
        assert_eq!(app.read(|cx| workspace.read(cx).mode()), Mode::Edit);
        visual.simulate_keystrokes("escape");
        click(&mut visual, "slides-evidence-badge-1");
        assert!(visual.debug_bounds("slides-evidence-no-image").is_some());
        click(&mut visual, "slides-evidence-translation");
        app.read(|cx| {
            let p = workspace.read(cx).popup.as_ref().unwrap();
            assert_eq!(p.id(), "peak");
            assert_eq!(p.article.blocks[0].1.as_ref(), "収録許可なし");
        });
        click(&mut visual, "slides-evidence-close");
        click(&mut visual, "slides-mode-read");
        visual.simulate_resize(size(px(420.), px(680.)));
        layout(&mut visual);
        click(&mut visual, "slides-evidence-badge-0");
        let chart = visual.debug_bounds("slides-evidence-image").unwrap();
        assert!(chart.left() >= px(0.) && chart.right() <= px(420.) && chart.size.width > px(300.));
        for _ in 0..4 {
            click(&mut visual, "slides-evidence-in");
        }
        assert!(
            visual
                .debug_bounds("slides-evidence-image")
                .unwrap()
                .size
                .width
                >= chart.size.width * 3.9
        );
        click(&mut visual, "slides-evidence-fit");
        assert_eq!(visual.debug_bounds("slides-evidence-image").unwrap(), chart);
        click(&mut visual, "slides-evidence-glossary");
        for id in [
            "slides-evidence-close",
            "slides-evidence-next",
            "slides-evidence-glossary",
            "slides-evidence-body",
        ] {
            let b = visual.debug_bounds(id).unwrap();
            assert!(
                b.left() >= px(0.) && b.right() <= px(420.) && b.size.height > px(0.),
                "{id} {b:?}"
            );
        }
        visual.simulate_keystrokes("pagedown right delete escape");
        app.read(|cx| {
            let w = workspace.read(cx);
            assert_eq!(w.mode(), Mode::Read);
            assert!(w.popup.is_none());
            assert_eq!(w.model.selected, [1]);
            assert_eq!(w.model.page, 0);
            assert_eq!(w.model.deck(), &original);
        });
        click(&mut visual, "slides-mode-present");
        let stage = app.read(|cx| workspace.read(cx).stage_window()).unwrap();
        let mut present = VisualTestContext::from_window(stage, &app);
        assert!(present.debug_bounds("slides-object-0").is_some());
        for id in [
            "slides-evidence",
            "slides-evidence-badge-0",
            "slides-evidence-item-1",
            "slides-evidence-dialog",
            "slides-evidence-body",
            "slides-edit-notes",
        ] {
            assert!(present.debug_bounds(id).is_none(), "leaked {id}");
        }
        present.simulate_keystrokes("right escape");
        app.run_until_parked();
        assert_eq!(app.read(|cx| workspace.read(cx).model.page), 1);
        Ok(())
    }

    #[test]
    fn slide_editor_evidence_lesson_jumps_by_title_and_brings_aliases_into_reach() -> Result<()> {
        let app = TestAppContext::single();
        let loaded = lesson_fixture()?;
        let original = loaded.0.deck().clone();
        let (handle, workspace) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|cx| Workspace::new(loaded, Locale::supported("en").unwrap(), cx))
            })
        })?;
        app.simulate_window_resize(handle, size(px(1100.), px(810.)));
        let mut visual = VisualTestContext::from_window(handle, &app);
        layout(&mut visual);
        click(&mut visual, "slides-evidence-badge-0");
        let caption = visual
            .debug_bounds("slides-evidence-lesson-caption")
            .unwrap();
        let answer = visual.debug_bounds("slides-evidence-answer").unwrap();
        let figure = visual.debug_bounds("slides-evidence-image").unwrap();
        assert!(caption.bottom() <= figure.top() && answer.left() >= figure.right());
        assert_eq!(
            app.read(|cx| workspace
                .read(cx)
                .popup
                .as_ref()
                .unwrap()
                .lesson
                .as_ref()
                .unwrap()
                .answers
                .clone()),
            [SharedString::from(original.slides[0].items[0].text.clone())]
        );
        click(&mut visual, "slides-evidence-questions");
        click(&mut visual, "slides-evidence-question-1");
        app.read(|cx| {
            let p = workspace.read(cx).popup.as_ref().unwrap();
            assert_eq!(p.id(), "method");
            assert_eq!(p.ids, ["chart", "method"]);
            assert!(p.article.locator.contains("p. 2"));
        });
        click(&mut visual, "slides-evidence-questions");
        visual.simulate_keystrokes("end");
        layout(&mut visual);
        let list = visual.debug_bounds("slides-evidence-directory").unwrap();
        let last = visual.debug_bounds("slides-evidence-question-18").unwrap();
        assert!(last.top() >= list.top() && last.bottom() <= list.bottom());
        visual.simulate_keystrokes("enter");
        layout(&mut visual);
        app.read(|cx| {
            let w = workspace.read(cx);
            let p = w.popup.as_ref().unwrap();
            assert_eq!(p.id(), "question-19");
            assert!(p.article.title.contains("station 19"));
            assert!(p.article.locator.contains("Station 19, morning entry"));
            let lesson = p.lesson.as_ref().unwrap();
            assert_eq!(lesson.answers[0].as_ref(), original.slides[1].items[2].text);
            assert_eq!(lesson.terms, [(0, "水位".into()), (2, "満潮".into())]);
            assert_eq!(w.model.page, 0);
            assert_eq!(w.model.deck(), &original);
        });
        assert!(visual.debug_bounds("slides-evidence-no-image").is_some());
        click(&mut visual, "slides-evidence-term-0");
        app.read(|cx| {
            let p = workspace.read(cx).popup.as_ref().unwrap();
            assert_eq!(p.tab, Tab::Glossary);
            assert!(p.article.blocks[0].0.contains("water level"));
            assert!(p.article.blocks[1].0.contains("datum"));
        });
        visual.simulate_keystrokes("escape");
        click(&mut visual, "slides-mode-read");
        visual.simulate_resize(size(px(420.), px(680.)));
        layout(&mut visual);
        click(&mut visual, "slides-evidence-badge-0");
        let figure = visual.debug_bounds("slides-evidence-image").unwrap();
        let answer = visual.debug_bounds("slides-evidence-answer").unwrap();
        assert!(figure.right() <= px(420.) && answer.top() >= figure.bottom());
        visual.simulate_keystrokes("end");
        layout(&mut visual);
        assert!(
            app.read(|cx| workspace.read(cx).popup.as_ref().unwrap().scroll.offset().y < px(0.))
        );
        visual.simulate_keystrokes("escape");
        app.read(|cx| {
            let w = workspace.read(cx);
            assert_eq!(w.mode(), Mode::Read);
            assert!(w.popup.is_none());
            assert_eq!(w.model.deck(), &original);
        });
        Ok(())
    }

    #[test]
    fn slide_editor_evidence_preserves_ime_draft_focus_drag_undo_and_save() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("edited.slides.json");
        let mut deck = fixture()?.0.deck().clone();
        let lecture = "Each station records the gauge at the top of the hour.\n\n".repeat(600);
        deck.extra.get_mut("evidence_study").unwrap()["sections"][0]["lecture"] =
            lecture.clone().into();
        let loaded = Loaded::new(deck.clone(), None)?;
        let app = TestAppContext::single();
        let (handle, w) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|cx| Workspace::new(loaded, Locale::supported("en").unwrap(), cx))
            })
        })?;
        app.simulate_window_resize(handle, size(px(1100.), px(810.)));
        app.run_until_parked();
        let mut visual = VisualTestContext::from_window(handle, &app);
        layout(&mut visual);
        let from = visual.debug_bounds("slides-object-0").unwrap().center();
        let to = from + gpui_kit::point(px(15.), px(12.));
        visual.simulate_mouse_down(from, MouseButton::Left, Default::default());
        visual.simulate_mouse_move(to, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(to, MouseButton::Left, Default::default());
        let input = visual.update(|window, cx| {
            w.update(cx, |v, cx| {
                assert_eq!(v.model.selected, [0]);
                assert!(v.model.first().unwrap().x > deck.slides[0].items[0].x);
                v.start(Field::Text, window, cx);
                v.test_input().unwrap()
            })
        });
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
            input.update(cx, |i, cx| {
                i.replace_and_mark_text_in_range(None, "ひがし", Some(3..3), window, cx)
            });
        });
        click(&mut visual, "slides-evidence");
        visual.update(|window, cx| {
            assert!(w.read(cx).popup.is_none());
            assert!(crate::composing(&input, window, cx));
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            input.update(cx, |i, cx| {
                i.replace_text_in_range(None, "東桟橋の朝", window, cx)
            });
        });
        click(&mut visual, "slides-evidence-item-0");
        app.read(|cx| {
            let v = w.read(cx);
            let lesson = v.popup.as_ref().unwrap().lesson.as_ref().unwrap();
            assert_eq!(lesson.answers[0].as_ref(), deck.slides[0].items[0].text);
        });
        click(&mut visual, "slides-evidence-explanation");
        visual.simulate_keystrokes("end cmd-z cmd-s delete tab");
        visual.update(|window, cx| {
            let v = w.read(cx);
            let p = v.popup.as_ref().unwrap();
            assert!(p.focus.contains_focused(window, cx));
            assert_eq!(p.article.blocks[0].1.len(), lecture.len());
            assert!(p.scroll.offset().y < -px(2000.));
            assert_eq!(v.model.page, 0);
            assert_eq!(v.model.selected, [0]);
            assert_eq!(input.read(cx).value().as_ref(), "東桟橋の朝");
            assert!(!v.busy);
        });
        visual.simulate_keystrokes("escape");
        visual.update(|window, cx| {
            assert!(w.read(cx).popup.is_none());
            assert_eq!(w.read(cx).test_input(), Some(input.clone()));
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
        });
        click(&mut visual, "slides-apply");
        visual.simulate_keystrokes("cmd-z cmd-z");
        assert_eq!(app.read(|cx| w.read(cx).model.deck().clone()), deck);
        visual.simulate_keystrokes("cmd-shift-z cmd-shift-z");
        click(&mut visual, "slides-save");
        app.simulate_new_path_selection(|_| Some(path.clone()));
        app.run_until_parked();
        assert!(!app.read(|cx| w.read(cx).protected()));
        let reloaded = Loaded::from_local_deck(path)?;
        let model = &reloaded.0;
        assert_eq!(model.deck().slides.len(), 2);
        assert_eq!(model.slide().items[0].text, "東桟橋の朝");
        assert_eq!(model.deck().extra, deck.extra);
        assert_eq!(model.book.as_ref().unwrap().links[0].len(), 2);
        let book = model.book.as_ref().unwrap();
        let lesson = Lesson::new(
            book,
            model.deck(),
            book.data.section("chart").unwrap(),
            Some((0, 0)),
            Locale::JAPANESE,
        );
        assert_eq!(lesson.answers[0].as_ref(), "東桟橋の朝");
        let legacy = Lesson::new(
            book,
            model.deck(),
            book.data.section("method").unwrap(),
            Some((1, 0)),
            Locale::JAPANESE,
        );
        assert!(legacy.answers.is_empty());
        assert!(!legacy.lecture.is_empty());
        Ok(())
    }

    #[test]
    fn slide_editor_evidence_paired_pdf_preview_does_not_turn_slides() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("blue-bay.pdf");
        std::fs::write(
            &path,
            fuzukue_reading::deck_export::pdf(include_str!(
                "../../../../../../../tests/fixtures/study-reader/pages.slides.json"
            ))?,
        )?;
        let loaded = fixture()?;
        let app = TestAppContext::single();
        let mut editor = None;
        let (handle, _) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                let workspace =
                    Workspace::embed_loaded(loaded, Locale::JAPANESE, Mode::Read, None, cx);
                editor = Some(workspace.clone());
                cx.new(|cx| {
                    crate::rich_document::Viewer::for_slides(
                        workspace,
                        Locale::JAPANESE,
                        "127.0.0.1:1".parse().unwrap(),
                        None,
                        cx,
                    )
                })
            })
        })?;
        let w = editor.unwrap();
        app.simulate_window_resize(handle, size(px(1040.), px(800.)));
        app.run_until_parked();
        let mut visual = VisualTestContext::from_window(handle, &app);
        click(&mut visual, "slides-evidence");
        assert!(visual.debug_bounds("slides-evidence-paired").is_none());
        visual.simulate_keystrokes("escape");
        click(&mut visual, "document-pdf");
        click(&mut visual, "document-local");
        app.simulate_path_prompt_response(|_| Some(vec![path]));
        app.run_until_parked();
        click(&mut visual, "slides-mode-read");
        click(&mut visual, "slides-evidence-item-0");
        click(&mut visual, "slides-evidence-next");
        let pdf = app.read(|cx| w.read(cx).paired_pdf.as_ref().unwrap().upgrade().unwrap());
        let before = app.read(|cx| pdf.read(cx).reading_position());
        click(&mut visual, "slides-evidence-paired");
        assert!(visual.debug_bounds("slides-evidence-image").is_some());
        app.read(|cx| {
            let v = w.read(cx);
            assert_eq!(v.paired_page(cx).unwrap().1, 1);
            assert!(matches!(
                v.popup.as_ref().unwrap().pdf,
                Some(PdfPreview::Ready(..))
            ));
            assert_eq!(v.model.page, 0);
            assert_eq!(
                pdf.read(cx).reading_position().map(|p| p.page),
                before.map(|p| p.page)
            );
        });
        click(&mut visual, "slides-evidence-previous");
        assert!(app.read(|cx| w.read(cx).popup.as_ref().unwrap().pdf.is_none()));
        Ok(())
    }
}
