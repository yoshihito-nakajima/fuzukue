use super::*;
use anyhow::Result;
use std::fs;

const STUDY: &str =
    include_str!("../../../../../../../tests/fixtures/study-reader/garden-pdf.study.md");
const PAGES: &str =
    include_str!("../../../../../../../tests/fixtures/study-reader/pages.slides.json");

#[test]
fn document_modes_private_conversion_is_once_and_respects_rights() {
    super::super::tests::with_study_app(|cx| {
        let fixture = STUDY.replace("転載・改変可。", "引用不可。");
        let (window, viewer) = gpui_kit::open_window(Default::default(), cx, |_, cx| {
            cx.new(|_| Viewer::from_source("sample.study.md".into(), px(0.), fixture.clone()))
        })
        .unwrap();
        window
            .update(cx, |_, w, cx| {
                viewer.update(cx, |v, cx| {
                    v.return_to_study_section("noon", cx);
                    v.choose_surface(Surface::Edit, w, cx);
                    assert!(v.modes.deck.is_none());
                    assert_eq!(v.modes.request, Some(Surface::Edit));
                    v.create_material(w, cx);
                    let workspace = v.modes.deck.clone().unwrap();
                    let deck = workspace.read(cx).test_deck();
                    assert_eq!(deck.extra["private"], true);
                    assert!(deck.slides[0].notes.is_empty());
                    assert!(!deck.slides[0].extra.contains_key("excerpts"));
                    assert!(deck.slides[0].extra.contains_key("warning"));
                    assert_eq!(workspace.read(cx).current_section(), Some("noon"));
                    assert_eq!(workspace.read(cx).pdf_page(), Some(1));
                    v.choose_surface(Surface::Reader, w, cx);
                    v.return_to_study_section("dawn", cx);
                    v.choose_surface(Surface::Edit, w, cx);
                    v.create_material(w, cx);
                    assert_eq!(v.modes.deck.as_ref(), Some(&workspace));
                    assert_eq!(workspace.read(cx).current_section(), Some("dawn"));
                    assert!(v.deck_protected(cx));
                    assert_eq!(v.document.source, fixture);
                });
            })
            .unwrap();
    });
}

#[test]
fn document_modes_only_explicit_local_files_are_valid_pairs() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let invalid = folder.path().join("deck.pptx");
    fs::write(&invalid, PAGES)?;
    assert!(Pair::local(invalid.clone(), false, true).is_err());
    assert!(Pair::local(invalid, true, false).is_err());
    assert!(Pair::local(folder.path().join("absent.pdf"), true, false).is_err());
    let manuscript = folder.path().join("lesson.study.md");
    fs::write(&manuscript, STUDY)?;
    assert!(Pair::local(manuscript.clone(), false, false).is_err());
    assert!(matches!(
        Pair::local(manuscript, false, true)?,
        Pair::Study(_)
    ));
    Ok(())
}

#[cfg(all(target_os = "macos", debug_assertions))]
mod native {
    use super::*;
    use fuzukue_reading::{deck, deck_export};
    use gpui_kit::{size, EntityInputHandler, TestAppContext, VisualTestContext};
    use slide_editor::Loaded;

    fn click(visual: &mut VisualTestContext, id: &'static str) {
        visual.run_until_parked();
        let bounds = visual
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"));
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    }

    fn pick(app: &TestAppContext, visual: &mut VisualTestContext, path: &Path) {
        click(visual, "document-local");
        assert!(app.did_prompt_for_paths());
        app.simulate_path_prompt_response(|_| Some(vec![path.to_owned()]));
        app.run_until_parked();
    }

    #[test]
    fn document_modes_edit_compare_present_escape_and_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let manuscript = dir.path().join("garden.study.md");
        let pdf_path = dir.path().join("source.pdf");
        let pdf_bytes = deck_export::pdf(PAGES)?;
        fs::write(&manuscript, STUDY)?;
        fs::write(&pdf_path, &pdf_bytes)?;
        let copy = dir.path().join("my.slides.json");
        let app = TestAppContext::single();
        let (handle, viewer) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|_| Viewer::from_source(manuscript.clone(), px(0.), STUDY.into()))
            })
        })?;
        app.simulate_window_resize(handle, size(px(1200.), px(820.)));
        app.run_until_parked();
        let mut visual = VisualTestContext::from_window(handle, &app);
        visual.update(|w, cx| {
            let s = viewer.read(cx).study.as_ref().unwrap();
            let focus = s.mode_focus.as_ref().unwrap()[Mode::Compare.index()].clone();
            focus.focus(w, cx);
            w.focus_next(cx);
            w.draw(cx).clear(cx);
        });
        visual.simulate_keystrokes("enter");
        visual.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
        });
        click(&mut visual, "document-create");
        let workspace = app.read(|cx| viewer.read(cx).modes.deck.clone().unwrap());
        assert_eq!(app.read(|cx| workspace.read(cx).mode()), Slides::Edit);
        click(&mut visual, "slides-text");
        visual.update(|w, cx| {
            let input = workspace.read(cx).test_input().unwrap();
            input.update(cx, |i, cx| {
                i.replace_text_in_range(None, "committed", w, cx)
            });
        });
        click(&mut visual, "slides-apply");
        click(&mut visual, "slides-edit-notes");
        let input = app.read(|cx| workspace.read(cx).test_input().unwrap());
        visual.update(|w, cx| {
            input.update(cx, |i, cx| {
                i.replace_and_mark_text_in_range(None, "へんかん", Some(4..4), w, cx);
            })
        });
        click(&mut visual, "document-compare");
        assert_eq!(app.read(|cx| viewer.read(cx).modes.surface), Surface::Edit);
        visual.update(|w, cx| {
            input.update(cx, |i, cx| {
                i.replace_text_in_range(None, "private notes", w, cx);
            })
        });
        click(&mut visual, "document-compare");
        // The sibling exists, but no picker has authorized it.
        assert!(visual.debug_bounds("document-choices").is_some());
        assert!(visual.debug_bounds("slides-edit-notes").is_none());
        pick(&app, &mut visual, &pdf_path);
        let pdf = app.read(|cx| viewer.read(cx).modes.pdf.clone().unwrap());
        visual.update(|w, cx| w.draw(cx).clear(cx));
        let left = visual.debug_bounds("document-pdf-pane").unwrap();
        let right = visual.debug_bounds("document-material-pane").unwrap();
        assert!(
            left.right() <= right.left() && left.size.width > px(300.),
            "{left:?} {right:?}"
        );
        app.update(|cx| {
            pdf.update(cx, |p, cx| {
                assert_eq!(p.loaded_bytes(), Some(pdf_bytes.as_slice()));
                p.set_zoom(1.4, cx);
            })
        });
        app.simulate_window_resize(handle, size(px(420.), px(780.)));
        app.run_until_parked();
        visual.update(|w, cx| w.draw(cx).clear(cx));
        let top = visual.debug_bounds("document-pdf-pane").unwrap();
        let bottom = visual.debug_bounds("document-material-pane").unwrap();
        assert!(
            top.bottom() <= bottom.top() && top.size.height > px(150.),
            "{top:?} {bottom:?}"
        );
        for id in [
            "document-pdf",
            "slides-mode-read",
            "document-compare",
            "slides-mode-edit",
            "slides-mode-present",
        ] {
            let b = visual.debug_bounds(id).unwrap();
            assert!(b.left() >= px(0.) && b.right() <= px(420.) && b.bottom() <= top.top());
        }
        click(&mut visual, "slides-mode-present");
        let stage = app.read(|cx| workspace.read(cx).stage_window().unwrap());
        let mut present = VisualTestContext::from_window(stage, &app);
        assert!(present.debug_bounds("slides-canvas").is_some());
        for id in [
            "document-modes",
            "slides-save",
            "slides-edit-notes",
            "slides-read-navigation",
        ] {
            assert!(present.debug_bounds(id).is_none());
        }
        present.simulate_keystrokes("right escape");
        app.run_until_parked();
        app.read(|cx| {
            let v = viewer.read(cx);
            assert_eq!(v.modes.surface, Surface::Compare);
            assert_eq!(v.study_section_id(), Some("noon"));
            assert_eq!(v.modes.pdf.as_ref(), Some(&pdf));
            assert_eq!(workspace.read(cx).mode(), Slides::Read);
            assert_eq!(workspace.read(cx).pdf_page(), Some(1));
            assert_eq!(pdf.read(cx).reading_position().unwrap().zoom, Some(1.4));
            assert!(v.deck_protected(cx));
        });
        click(&mut visual, "slides-read-previous");
        click(&mut visual, "slides-mode-edit");
        assert_eq!(app.read(|cx| workspace.read(cx).test_input()), Some(input));
        assert!(visual.debug_bounds("slides-grip-7").is_some());
        click(&mut visual, "slides-apply");
        click(&mut visual, "slides-mode-read");
        let committed = app.read(|cx| workspace.read(cx).test_deck().clone());
        assert_eq!(committed.slides[0].items.last().unwrap().text, "committed");
        assert_eq!(committed.slides[0].notes, "private notes");
        assert!(visual.debug_bounds("slides-object-7").is_some());
        click(&mut visual, "slides-mode-edit");
        visual.simulate_keystrokes("cmd-z");
        assert_ne!(
            app.read(|cx| workspace.read(cx).test_deck().clone()),
            committed
        );
        visual.simulate_keystrokes("cmd-shift-z");
        click(&mut visual, "slides-save");
        app.simulate_new_path_selection(|_| Some(copy.clone()));
        app.run_until_parked();
        assert_eq!(deck::parse(&fs::read_to_string(&copy)?)?, committed);
        click(&mut visual, "slides-back");
        assert!(app.read(|cx| viewer.read(cx).modes.deck.is_none()));
        visual.update(|w, cx| viewer.update(cx, |v, cx| v.choose_surface(Surface::Edit, w, cx)));
        pick(&app, &mut visual, &copy);
        app.read(|cx| {
            let v = viewer.read(cx);
            assert_eq!(
                v.modes.deck.as_ref().unwrap().read(cx).test_deck(),
                &committed
            );
            assert!(!v.deck_protected(cx));
        });
        assert_eq!(fs::read(&pdf_path)?, pdf_bytes);
        assert_eq!(fs::read_to_string(&manuscript)?, STUDY);
        Ok(())
    }

    #[test]
    fn document_modes_files_deck_missing_pdf_cancel_save_as_and_conflict() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let original = dir.path().join("pages.slides.json");
        let path = dir.path().join("chosen.pdf");
        fs::write(&original, PAGES)?;
        let bytes = deck_export::pdf(PAGES)?;
        fs::write(&path, &bytes)?;
        let app = TestAppContext::single();
        let loaded = Loaded::from_local_deck(original.clone())?;
        let (handle, host) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                let deck =
                    Workspace::embed_loaded(loaded, Locale::JAPANESE, Slides::Read, None, cx);
                cx.new(|cx| {
                    Viewer::for_slides(
                        deck,
                        Locale::JAPANESE,
                        "127.0.0.1:1".parse().unwrap(),
                        None,
                        cx,
                    )
                })
            })
        })?;
        app.simulate_window_resize(handle, size(px(1200.), px(800.)));
        let mut visual = VisualTestContext::from_window(handle, &app);
        click(&mut visual, "document-compare");
        click(&mut visual, "document-local");
        app.simulate_path_prompt_response(|_| None);
        app.run_until_parked();
        assert!(app.read(|cx| host.read(cx).modes.pdf.is_none()));
        pick(&app, &mut visual, &dir.path().join("missing.pdf"));
        assert!(app.read(|cx| host.read(cx).modes.error.is_some()));
        pick(&app, &mut visual, &path);
        assert!(app.read(|cx| host.read(cx).modes.pdf.is_some()));
        click(&mut visual, "slides-mode-edit");
        click(&mut visual, "slides-rect");
        click(&mut visual, "slides-copy");
        let copy = dir.path().join("copy.slides.json");
        app.simulate_new_path_selection(|_| Some(copy.clone()));
        app.run_until_parked();
        assert_eq!(
            deck::parse(&fs::read_to_string(&copy)?)?.slides[0]
                .items
                .len(),
            2
        );
        fs::write(&copy, "external change")?;
        click(&mut visual, "slides-rect");
        click(&mut visual, "slides-save");
        assert_eq!(fs::read_to_string(&copy)?, "external change");
        assert!(app.read(|cx| host.read(cx).deck_protected(cx)));
        click(&mut visual, "document-pdf");
        click(&mut visual, "slides-back");
        assert!(app.has_pending_prompt());
        app.simulate_prompt_answer(Locale::JAPANESE.text("slides-stay"));
        app.run_until_parked();
        assert!(app.read(|cx| host.read(cx).deck_protected(cx)));
        assert_eq!(fs::read_to_string(original)?, PAGES);
        assert_eq!(fs::read(path)?, bytes);
        Ok(())
    }

    fn open_pdf() -> Result<(TestAppContext, Entity<Viewer>, VisualTestContext)> {
        let app = TestAppContext::single();
        let (handle, viewer) = app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |w, cx| {
                let file = DocumentFile {
                    id: "test-pdf".into(),
                    locator: DocumentLocator {
                        toryo_id: "test".into(),
                        root_id: "root".into(),
                        relative_path: "test.pdf".into(),
                    },
                };
                cx.new(|cx| {
                    let mut viewer = Viewer::remote(
                        "127.0.0.1:1".parse().unwrap(),
                        file,
                        Locale::JAPANESE,
                        px(0.),
                    );
                    viewer
                        .apply_pair(Pair::Pdf(deck_export::pdf(PAGES).unwrap()), w, cx)
                        .unwrap();
                    viewer.remote.as_mut().unwrap().pdf = viewer.modes.pdf.take();
                    viewer
                })
            })
        })?;
        app.simulate_window_resize(handle, size(px(1080.), px(780.)));
        let visual = VisualTestContext::from_window(handle, &app);
        app.run_until_parked();
        Ok((app, viewer, visual))
    }

    #[test]
    fn document_modes_pdf_first_opens_existing_deck_without_conversion() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("unrelated-name.slides.json");
        let original = deck::from_study(STUDY)?;
        let json = deck::to_json(&original)?;
        fs::write(&path, &json)?;
        let (app, viewer, mut visual) = open_pdf()?;
        let pdf = app.read(|cx| viewer.read(cx).remote_pdf().unwrap().clone());
        app.update(|cx| {
            pdf.update(cx, |p, cx| {
                p.restore_reading_position(
                    ReadingPosition {
                        page: 1,
                        x: 0.,
                        y: 0.08,
                        zoom: Some(1.75),
                        fit_page: false,
                    },
                    cx,
                )
            })
        });
        click(&mut visual, "slides-mode-read");
        pick(&app, &mut visual, &path);
        let deck = app.read(|cx| viewer.read(cx).modes.deck.clone().unwrap());
        app.read(|cx| {
            assert_eq!(deck.read(cx).test_deck(), &original);
            assert_eq!(deck.read(cx).current_section(), Some("noon"));
            assert!(!viewer.read(cx).deck_protected(cx));
        });
        click(&mut visual, "document-compare");
        click(&mut visual, "slides-mode-edit");
        click(&mut visual, "document-pdf");
        app.read(|cx| {
            assert_eq!(viewer.read(cx).remote_pdf(), Some(&pdf));
            let position = pdf.read(cx).reading_position().unwrap();
            assert_eq!(position.page, 1);
            assert_eq!(position.zoom, Some(1.75));
            assert_eq!(viewer.read(cx).modes.deck.as_ref(), Some(&deck));
        });
        assert_eq!(fs::read_to_string(path)?, json);
        Ok(())
    }

    #[test]
    fn document_modes_pdf_first_chooses_study_and_retains_native_pdf() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let study = dir.path().join("lesson.study.md");
        fs::write(&study, STUDY)?;
        let (app, viewer, mut visual) = open_pdf()?;
        let pdf = app.read(|cx| viewer.read(cx).remote_pdf().unwrap().clone());
        click(&mut visual, "document-compare");
        assert!(app.read(|cx| viewer.read(cx).modes.deck.is_none()));
        pick(&app, &mut visual, &study);
        visual.update(|w, cx| {
            viewer.update(cx, |v, cx| {
                assert_eq!(v.study_section_id(), Some("dawn"));
                assert!(v.study_pdf.is_none());
                assert_eq!(v.remote_pdf(), Some(&pdf));
                assert!(v.return_to_study_section("noon", cx));
                assert_eq!(pdf.read(cx).reading_position().unwrap().page, 1);
                v.choose_surface(Surface::Edit, w, cx);
            });
        });
        click(&mut visual, "document-create");
        click(&mut visual, "document-compare");
        app.read(|cx| {
            let v = viewer.read(cx);
            assert_eq!(v.remote_pdf(), Some(&pdf));
            assert_eq!(
                v.modes.deck.as_ref().unwrap().read(cx).current_section(),
                Some("noon")
            );
            assert!(v.study_pdf.is_none());
        });
        assert_eq!(fs::read_to_string(&study)?, STUDY);
        Ok(())
    }
}
