use super::*;
use fuzukue_reading::deck::{self, Alignment};
use gpui_kit::point;
use std::fs;
use Action::*;

const TIDE: &[u8] = include_bytes!("../../../../../fuzukue-reading/tests/fixtures/tide.slides.json");
const STUDY: &[u8] = include_bytes!("../../../../../fuzukue-reading/tests/fixtures/tide.study.md");

fn sample() -> Result<Model> {
    Model::new(storage::import("test.slides.json", TIDE.into())?, false)
}

#[cfg(target_os = "macos")]
pub(super) fn chat_deck() -> DocumentFile {
    DocumentFile {
        id: "host-deck".into(),
        locator: fuzukue_server_protocol::DocumentLocator {
            toryo_id: "desk".into(),
            root_id: "project".into(),
            relative_path: "教材/潮位 1.slides.json".into(),
        },
    }
}

#[cfg(target_os = "macos")]
pub(super) fn isolated_files_tab(window: &mut Window, cx: &mut App) -> Entity<FilesTab> {
    cx.new(|cx| {
        FilesTab::new(
            gpui_kit::WeakEntity::new_invalid(),
            crate::files_tab::Pane::Main,
            "127.0.0.1:1".parse().unwrap(),
            Locale::JAPANESE,
            None,
            window,
            cx,
        )
    })
}

#[cfg(target_os = "macos")]
#[test]
fn slide_editor_chat_file_reuses_the_files_workspace_and_undo_history() -> Result<()> {
    use crate::files_tab::{ChatFile, FilesPanes};
    use gpui_kit::AppContext as _;

    let source = chat_deck();
    let app = gpui_kit::TestAppContext::single();
    let (handle, tab) = app.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(Default::default(), cx, |window, cx| isolated_files_tab(window, cx))
    })?;
    let panes = FilesPanes {
        tabs: vec![tab.clone()],
        ..Default::default()
    };
    let ChatFile::Slides(file) = ChatFile::from(source.clone()) else {
        panic!("Chat must use the deck loader");
    };
    // Run the Files loader without a listing or any network service.
    app.update(|cx| {
        tab.update(cx, |tab, cx| {
            tab.listing = Listing::Unavailable;
            let path = source.locator.relative_path.clone();
            tab.load_slides(
                async move { Ok(Some(Opened::import(&path, TIDE.into())?)) },
                Some(source.clone()),
                SlideOpen::Files { mode: Mode::Read, window: None },
                cx,
            );
        })
    });
    app.run_until_parked();
    app.update(|cx| cx.update_window(handle.into(), |_, window, cx| {
        let workspace = tab.read(cx).slides.clone().unwrap();
        assert_eq!(workspace.read(cx).mode(), Mode::Read);
        assert!(workspace.read(cx).saved.is_none());
        let mut other = file.clone();
        other.locator.toryo_id = "other".into();
        assert!(panes.open_deck(&other, cx).is_none());
        let (pane, viewer) = panes.open_deck(&file, cx).unwrap();
        assert_eq!(pane, tab.entity_id());
        viewer.update(cx, |viewer, cx| viewer.edit_open_slides(window, cx));
        assert_eq!(workspace.read(cx).mode(), Mode::Edit);
        let before = workspace.read(cx).model.deck().clone();
        workspace.update(cx, |editor, _| editor.model.apply(Add).unwrap());
        let (_, reopened) = panes.open_deck(&file, cx).unwrap();
        reopened.update(cx, |viewer, cx| viewer.edit_open_slides(window, cx));
        assert_eq!(reopened, viewer);
        assert_eq!(tab.read(cx).slides.as_ref(), Some(&workspace));
        assert!(panes.slide_draft(cx));
        workspace.update(cx, |editor, _| editor.model.apply(Undo).unwrap());
        assert_eq!(workspace.read(cx).model.deck(), &before);
    }))?;
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn slide_editor_files_row_still_requests_read_and_enforces_the_host_limit() -> Result<()> {
    use crate::files_tab::{location, Folder};
    use fuzukue_server_protocol::{DocumentRoot, FileEntry};

    let app = gpui_kit::TestAppContext::single();
    let (_, tab) = app.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(Default::default(), cx, |window, cx| isolated_files_tab(window, cx))
    })?;
    app.update(|cx| {
        tab.update(cx, |tab, cx| {
            let file = chat_deck();
            tab.history.current = Some(Folder {
                root: DocumentRoot {
                    name: "fixture".into(),
                    toryo_id: file.locator.toryo_id.clone(),
                    root_id: file.locator.root_id.clone(),
                },
                path: "教材".into(),
            });
            tab.listing = Listing::Rows(vec![location::row(FileEntry {
                name: "潮位 1.slides.json".into(),
                relative_path: file.locator.relative_path.clone(),
                is_directory: false,
                document_id: Some(file.id.clone()),
                size: Some(MAX_DOCUMENT_VIEW_BYTES as u64 + 1),
                modified: None,
            })]);
            tab.open_slide_row(0, cx);
            assert!(tab.loading_deck(&file));
            assert!(matches!(
                &tab.slide_task.as_ref().unwrap().origin,
                SlideOpen::Files { mode: Mode::Read, .. }
            ));
        });
    });
    app.run_until_parked();
    app.read(|cx| {
        let tab = tab.read(cx);
        assert!(tab.slide_error.as_ref().unwrap().contains(tab.locale.text("slides-host")));
        assert!(tab.slides.is_none() && tab.slide_source.is_none());
    });
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn slide_editor_chat_file_cancellation_and_read_failure_do_not_install_a_deck() -> Result<()> {
    let app = gpui_kit::TestAppContext::single();
    let (_, tab) = app.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(Default::default(), cx, |window, cx| isolated_files_tab(window, cx))
    })?;
    app.update(|cx| {
        tab.update(cx, |tab, cx| {
            tab.load_slides(
                std::future::pending(),
                Some(chat_deck()),
                SlideOpen::Chat { opening: None },
                cx,
            );
            assert!(tab.loading_deck(&chat_deck()));
            tab.cancel_chat_slides(cx);
            assert!(tab.slide_task.is_none());
            tab.load_slides(
                async { anyhow::bail!("access denied") },
                Some(chat_deck()),
                SlideOpen::Files { mode: Mode::Read, window: None },
                cx,
            );
            // A later link cancels only chat reads, never an explicit Files request.
            tab.cancel_chat_slides(cx);
            assert!(tab.slide_task.is_some());
        });
    });
    app.run_until_parked();
    app.read(|cx| {
        let tab = tab.read(cx);
        assert!(tab.slide_error.as_deref().unwrap().contains("access denied"));
        assert!(tab.slides.is_none() && tab.slide_source.is_none() && tab.slide_task.is_none());
    });
    // A successful read arriving after the client went away must also be ignored.
    app.update(|cx| {
        tab.update(cx, |tab, cx| {
            tab.load_slides(
                async { Ok(Some(Opened::import("sample.slides.json", TIDE.into())?)) },
                Some(chat_deck()),
                SlideOpen::Chat { opening: None },
                cx,
            );
        });
    });
    app.run_until_parked();
    assert!(app.read(|cx| tab.read(cx).slides.is_none()));
    Ok(())
}

#[test]
fn slide_editor_controls_and_history() -> Result<()> {
    let mut m = sample()?;
    m.apply(Add)?;
    m.edit(Field::Title, "比較".into())?;
    m.apply(Insert("text"))?;
    m.edit(Field::Text, "潮位\n日本語".into())?;
    m.apply(Bold)?;
    m.apply(Ink("#2563EB"))?;
    m.apply(Size(4.))?;
    m.apply(Justify("center"))?;
    let i = m.first().unwrap();
    assert!(i.bold && i.font_size == 28. && i.color == "#2563EB" && i.align == "center");
    m.edit(Field::Notes, "発表用".into())?;
    m.apply(Duplicate)?;
    assert_ne!(m.deck().slides[1].id, m.slide().id);
    m.apply(Shift(-1))?;
    assert_eq!(m.page, 1);
    m.apply(Remove)?;
    assert_eq!(m.slide().notes, "発表用");
    m.apply(Undo)?;
    assert_eq!(m.deck().slides.len(), 3);
    m.apply(Redo)?;
    assert_eq!(m.deck().slides.len(), 2);
    assert!(m.dirty);
    Ok(())
}

#[test]
fn slide_editor_selection_group_move_resize() -> Result<()> {
    let mut m = Model::new(blank(Locale::JAPANESE), true)?;
    m.apply(Insert("rect"))?;
    m.apply(Insert("note"))?;
    m.select(0, true);
    m.apply(Align(Alignment::Left))?;
    m.apply(Group(true))?;
    m.selected.clear();
    m.select(0, false);
    assert_eq!(m.selected.len(), 2);
    let before = m.slide().clone();
    m.motion(Motion {
        resize: false,
        dx: 40.,
        dy: -4.,
    })?;
    for i in &m.slide().items {
        assert_eq!(i.x, before.items[0].x + 40.)
    }
    m.apply(Undo)?;
    assert_eq!(m.slide(), &before);
    m.select(1, false);
    m.apply(Group(false))?;
    m.selected.clear();
    m.select(0, false);
    m.motion(Motion {
        resize: true,
        dx: 33.,
        dy: -1000.,
    })?;
    assert_eq!(m.slide().items[0].h, 1.);
    assert_eq!(m.slide().items[1].w, before.items[1].w);
    m.apply(Front)?;
    assert_eq!(m.slide().items[1].id, before.items[0].id);
    m.apply(Delete)?;
    assert!(m.apply(Remove).is_err());
    Ok(())
}

#[test]
fn slide_editor_copies_rich_objects_in_order_and_round_trips() -> Result<()> {
    use deck::{Item, Slide};

    let dir = tempfile::tempdir()?;
    let image_path = dir.path().join("swatch.png");
    image::RgbImage::from_pixel(8, 8, image::Rgb([9, 65, 124])).save(&image_path)?;
    let mut image = storage::picture(&image_path)?;
    [image.x, image.y, image.w, image.h] = [900., 480., 60., 60.];
    image.group = "source-group".into();
    image.crop = Some([0.05, 0., 0.25, 0.]);
    image.link = "https://example.org/image".into();
    image.source = "架空図 1".into();
    image
        .extra
        .insert("provenance".into(), serde_json::json!({"figure": 1}));
    let mut arrow = Item::new("arrow", "arrow", [840., 490., 120., 40.]);
    arrow.rotate = 90.;
    arrow.group = image.group.clone();
    let mut text = Item::new("text", "text", [60., 50., 160., 40.]);
    text.text = "架空の注釈".into();
    let mut background = image.clone();
    background.id = "locked".into();
    background
        .extra
        .insert("pdf_background".into(), true.into());

    let mut deck = blank(Locale::JAPANESE);
    deck.slides[0].notes = "資料側のノート".into();
    let mut target = Slide::new("destination", "貼り付け先");
    target.notes = "貼り付け先のノート".into();
    deck.slides[0].items = vec![background, image, text, arrow];
    deck.slides.push(target);
    let mut m = Model::new(deck.clone(), false)?;
    m.select(3, false);
    m.select(2, true);
    assert_eq!(m.selected, [1, 3, 2]);
    m.apply(CopyObjects)?;
    m.apply(SelectAll)?;
    assert_eq!(m.selected, [1, 2, 3]);
    assert_eq!(m.deck(), &deck);
    assert!(!m.dirty);
    m.apply(Undo)?;
    assert_eq!(m.selected, [1, 2, 3]);

    m.apply(DuplicateObjects)?;
    assert_eq!(m.page, 0);
    assert_eq!(m.selected, [4, 5, 6]);
    let (dx, dy) = (-16., -16.);
    let duplicated = m.deck().clone();
    let copies = &m.slide().items[4..];
    assert_eq!(copies[0].group, copies[2].group);
    assert_ne!(copies[0].group, "source-group");
    assert!(copies[1].group.is_empty());
    for (copy, source) in copies.iter().zip(&deck.slides[0].items[1..]) {
        assert_eq!((copy.x, copy.y), (source.x + dx, source.y + dy));
        assert_ne!(copy.id, source.id);
        let mut normalized = copy.clone();
        (normalized.x, normalized.y) = (source.x, source.y);
        normalized.group.clone_from(&source.group);
        normalized.id.clone_from(&source.id);
        assert_eq!(&normalized, source);
    }
    m.apply(Undo)?;
    assert_eq!(m.deck(), &deck);
    m.apply(Redo)?;
    assert_eq!(m.deck(), &duplicated);

    m.apply(Go(1))?;
    assert!(m.paste(|_| anyhow::bail!("preview rejected")).is_err());
    assert!(m.selected.is_empty());
    assert_eq!(m.deck(), &duplicated);
    m.paste(|d| {
        assert_eq!(storage::pictures(d, Pictures::new())?.len(), 1);
        Ok(())
    })?;
    assert_eq!(m.selected, [0, 1, 2]);
    assert_eq!(m.page, 1);
    assert_eq!(m.slide().notes, deck.slides[1].notes);
    assert_eq!(m.deck().slides[0], duplicated.slides[0]);
    let pasted = m.deck().clone();
    let copies = &m.slide().items;
    assert_eq!(copies[0].group, copies[2].group);
    assert_ne!(copies[0].group, duplicated.slides[0].items[4].group);
    for ((copy, source), duplicate) in copies
        .iter()
        .zip(&deck.slides[0].items[1..])
        .zip(&duplicated.slides[0].items[4..])
    {
        assert_ne!(copy.id, source.id);
        assert_ne!(copy.id, duplicate.id);
        let mut normalized = copy.clone();
        normalized.group.clone_from(&source.group);
        normalized.id.clone_from(&source.id);
        assert_eq!(&normalized, source);
    }
    m.apply(Undo)?;
    assert_eq!(m.page, 1);
    assert_eq!(m.deck(), &duplicated);
    m.apply(Redo)?;
    assert_eq!(m.deck(), &pasted);
    let path = dir.path().join("pasted.slides.json");
    storage::output(m.deck(), Format::Json, &path, None)?;
    let (reopened, _) = storage::local(path)?;
    assert_eq!(reopened, pasted);
    assert!(!Model::new(reopened, false)?.can_paste());
    Ok(())
}

#[test]
fn slide_editor_scaled_drag() {
    for (w, h, scale) in [(988., 568., 1.), (508., 600., 0.5), (980., 163., 0.25)] {
        assert_eq!(view::scale([w, h]), scale);
        let mut drag = Drag {
            start: point(px(30.), px(40.)),
            scale,
            motion: Motion {
                resize: false,
                dx: 0.,
                dy: 0.,
            },
        };
        drag.update(point(px(30. + scale * 80.), px(40. - scale * 12.)));
        assert_eq!((drag.motion.dx, drag.motion.dy), (80., -12.));
    }
}

#[test]
fn slide_editor_source_conversions_are_static() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tex = dir.path().join("source.tex");
    let original=br"\documentclass{beamer}\begin{document}\begin{frame}{T}Hi\includegraphics{absent.png}\end{frame}\end{document}";
    fs::write(&tex, original)?;
    let (deck, saved) = storage::local(tex.clone())?;
    assert!(saved.is_none());
    assert!(deck
        .slides
        .iter()
        .flat_map(|s| &s.items)
        .any(|i| i.kind == "raw" || (i.kind == "image" && i.src.is_empty())));
    storage::output(
        &deck,
        Format::Json,
        &dir.path().join("copy.slides.json"),
        None,
    )?;
    assert_eq!(fs::read(tex)?, original);
    let study = storage::import("lesson.study.md", STUDY.into())?;
    assert!(study.extra.contains_key("study_id"));
    assert!(study.slides[0].extra.contains_key("study"));
    assert!(storage::import("x.md", STUDY.into()).is_err());
    Ok(())
}

#[test]
fn slide_editor_guard_bad_links_and_assets() -> Result<()> {
    let mut m = sample()?;
    m.select(1, false);
    let old = m.deck().clone();
    for url in [
        "file:///etc/passwd",
        "javascript:noop",
        "data:text/plain,abc",
    ] {
        assert!(m.edit(Field::Link, url.into()).is_err());
        assert_eq!(m.deck(), &old);
    }
    m.edit(Field::Source, "原図 3".into())?;
    m.edit(Field::Link, "https://example.org/p#figure".into())?;
    for src in [
        "../pic.png",
        "https://example.org/a",
        "data:image/png;base64,AA==",
    ] {
        let mut i = deck::Item::new("bad", "image", [0., 1., 2., 3.]);
        i.src = src.into();
        assert!(m.insert(i).is_err());
    }
    assert!(storage::import("bad.slides.json", vec![255]).is_err());
    assert!(storage::import("bad.pdf", b"oops".to_vec()).is_err());
    Ok(())
}

#[test]
fn slide_editor_save_reopen_conflict_and_validation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("deck.slides.json");
    let mut m = sample()?;
    m.select(0, false);
    m.edit(Field::Text, "見出し".into())?;
    storage::output(m.deck(), Format::Json, &path, None)?;
    let (mut deck, saved) = storage::local(path.clone())?;
    assert_eq!(&deck, m.deck());
    deck.title = "改訂".into();
    let next = storage::output(&deck, Format::Json, &path, saved.as_ref())?;
    assert_eq!(storage::local(path.clone())?.0, deck);
    deck.version = 2;
    assert!(storage::output(&deck, Format::Json, &path, next.as_ref()).is_err());
    assert_eq!(storage::local(path.clone())?.0.title, "改訂");
    fs::write(&path, b"external")?;
    assert!(storage::output(m.deck(), Format::Json, &path, next.as_ref()).is_err());
    assert_eq!(fs::read(path)?, b"external");
    Ok(())
}

#[test]
fn slide_editor_paths_and_no_overwrite() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let m = sample()?;
    for format in [Format::Json, Format::Pdf, Format::Pptx, Format::Beamer] {
        let p = dir.path().join(format.suggestion());
        fs::write(&p, b"untouched")?;
        assert!(storage::output(m.deck(), format, &p, None).is_err());
        assert_eq!(fs::read(p)?, b"untouched");
        assert!(storage::output(m.deck(), format, format.suggestion().as_ref(), None).is_err());
        assert!(storage::output(m.deck(), format, &dir.path().join("wrong.txt"), None).is_err());
    }
    assert!(storage::local("host.slides.json".into()).is_err());
    assert!(storage::local(dir.path().join("../deck.slides.json")).is_err());
    assert!(storage::local(dir.path().join("doc:1.slides.json")).is_err());
    #[cfg(unix)]
    {
        let link = dir.path().join("symlink.slides.json");
        let original = dir.path().join("a.slides.json");
        fs::write(&original, TIDE)?;
        std::os::unix::fs::symlink(original, &link)?;
        assert!(storage::local(link).is_err());
    }
    Ok(())
}

#[test]
fn slide_editor_large_local_image_crop_and_exports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("photo.png");
    let pixels = image::RgbImage::from_fn(320, 320, |x, y| {
        let v = (x + y * 320).wrapping_mul(2654435761);
        image::Rgb([(v >> 24) as u8, (v >> 8) as u8, (v ^ y) as u8])
    });
    pixels.save(&path)?;
    let mut m = sample()?;
    m.insert(storage::picture(&path)?)?;
    m.apply(Crop(Some(1)))?;
    assert_eq!(m.first().unwrap().crop, Some([0., 0.05, 0., 0.]));
    let path = dir.path().join("large.slides.json");
    storage::output(m.deck(), Format::Json, &path, None)?;
    assert!(path.metadata()?.len() > fuzukue_server_protocol::MAX_DOCUMENT_BYTES as u64);
    let (deck, saved) = storage::local(path)?;
    assert_eq!(&deck, m.deck());
    let loaded = Loaded::new(deck, saved)?;
    assert_eq!(loaded.1.len(), 1);

    // A local presentation can exceed even the host viewer's range cap.
    // Reused images should consume just one decoded preview.
    let mut large = loaded.0.deck().clone();
    let item = large.slides[0].items.last().unwrap().clone();
    for n in 0..MAX_DOCUMENT_VIEW_BYTES / item.src.len() + 1 {
        let mut image = item.clone();
        image.id = format!("reused{n}");
        large.slides[0].items.push(image);
    }
    let local = dir.path().join("beyond-host.slides.json");
    storage::output(&large, Format::Json, &local, None)?;
    assert!(local.metadata()?.len() > MAX_DOCUMENT_VIEW_BYTES as u64);
    let (reopened, saved) = storage::local(local)?;
    assert_eq!(reopened, large);
    assert_eq!(Loaded::new(reopened, saved)?.1.len(), 1);
    for format in [Format::Pdf, Format::Pptx, Format::Beamer] {
        let p = dir.path().join(format.suggestion());
        storage::output(loaded.0.deck(), format, &p, None)?;
        match format {
            Format::Pdf => assert!(fs::read(p)?.starts_with(b"%PDF-")),
            Format::Pptx => assert!(fs::read(p)?.starts_with(b"PK")),
            Format::Beamer => {
                assert_eq!(p.read_dir()?.count(), 2);
                let tex = fs::read_to_string(p.join("slides.tex"))?;
                assert!(tex.contains("includegraphics"));
                assert_eq!(&deck::from_beamer(&tex)?, loaded.0.deck());
            }
            _ => unreachable!(),
        }
    }
    Ok(())
}

#[test]
fn slide_editor_pdf_background_overlay() -> Result<()> {
    let mut source = Model::new(blank(Locale::JAPANESE), true)?;
    source.apply(Insert("rect"))?;
    let pdf = fuzukue_reading::deck_export::pdf(&deck::to_json(source.deck())?)?;
    let mut m = Model::new(storage::import("test.PDF", pdf)?, true)?;
    m.select(0, false);
    assert!(m.selected.is_empty());
    let page = m.slide().items[0].clone();
    assert!(model::background(&page) && page.src.starts_with("data:image/jpeg;base64,"));
    assert!(page.w <= 960.001 && page.h <= 540.001);
    m.apply(Insert("highlight"))?;
    m.apply(Insert("arrow"))?;
    assert_eq!(m.slide().items[0], page);
    assert_eq!(deck::parse(&deck::to_json(m.deck())?)?, *m.deck());
    Ok(())
}

#[test]
fn slide_editor_bilingual_labels() {
    for lang in ["ja", "en"] {
        let locale = Locale::supported(lang).unwrap();
        for name in [
            "slides-new",
            "slides-local",
            "slides-save",
            "slides-notes",
            "slides-hint",
            "slides-private",
            "slides-host",
            "slides-discard",
            "slides-copy-objects",
            "slides-paste-objects",
            "slides-duplicate-objects",
            "slides-select-all",
            "slides-nudge-left",
            "slides-nudge-up",
            "slides-nudge-down",
            "slides-nudge-right",
            "slides-mode-read",
            "slides-mode-edit",
            "slides-mode-present",
            "slides-read-previous",
            "slides-read-next",
            "slides-resume-draft",
        ] {
            assert_ne!(locale.text(name), "�", "{lang}: {name}");
        }
    }
}

#[cfg(target_os = "macos")]
fn mode_fixture() -> Deck {
    let mut deck = Deck::new("Synthetic slides");
    for (id, section) in [("one", "first"), ("two", "second"), ("three", "second")] {
        let mut slide = Slide::new(id, id);
        slide
            .extra
            .insert("study".into(), serde_json::json!({"section": section}));
        slide.notes = "Synthetic speaker notes".into();
        let mut item = deck::Item::new("text", "text", [80., 80., 380., 100.]);
        item.text = id.into();
        slide.items.push(item);
        deck.slides.push(slide);
    }
    deck
}

#[cfg(all(target_os = "macos", debug_assertions))]
#[test]
fn slide_editor_read_navigation_is_focusable_and_passive() -> Result<()> {
    use gpui_kit::{size, KeyUpEvent, Keystroke, MouseButton};

    let deck = mode_fixture();
    let loaded = Loaded::new(deck.clone(), None)?;
    let app = gpui_kit::TestAppContext::single();
    let (handle, workspace) = app.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(Default::default(), cx, |_, cx| {
            cx.new(|cx| {
                let mut workspace = Workspace::new(loaded, Locale::supported("en").unwrap(), cx);
                workspace.model.select(0, false);
                workspace
            })
        })
    })?;
    app.simulate_window_resize(handle, size(px(420.), px(680.)));
    app.run_until_parked();
    let mut visual = gpui_kit::VisualTestContext::from_window(handle, &app);
    visual.simulate_keystrokes("tab tab"); // Files, then Read.
    app.update(|cx| handle.update(cx, |_, window, cx| window.draw(cx).clear(cx)))?;
    visual.simulate_keystrokes("enter");
    visual.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(app.read(|cx| workspace.read(cx).mode()), Mode::Read);
    let read = visual.debug_bounds("slides-mode-read").unwrap();
    let edit = visual.debug_bounds("slides-mode-edit").unwrap();
    let present = visual.debug_bounds("slides-mode-present").unwrap();
    assert!(read.right() <= edit.left() && edit.right() <= present.left());
    assert!(present.right() <= px(420.));
    for id in ["slides-save", "slides-grip-0", "slides-edit-notes"] {
        assert!(
            visual.debug_bounds(id).is_none(),
            "Read unexpectedly drew {id}"
        );
    }
    let text = visual.debug_bounds("slides-object-0").unwrap().center();
    visual.simulate_mouse_down(text, MouseButton::Left, Default::default());
    visual.simulate_mouse_move(
        text + point(px(60.), px(30.)),
        MouseButton::Left,
        Default::default(),
    );
    visual.simulate_mouse_up(text, MouseButton::Left, Default::default());
    visual.simulate_keystrokes("cmd-a cmd-d cmd-z cmd-s delete space pagedown right");
    app.read(|cx| {
        let workspace = workspace.read(cx);
        assert_eq!(workspace.model.page, 2);
        assert_eq!(workspace.model.deck(), &deck);
        assert!(!workspace.busy);
    });
    let previous = visual
        .debug_bounds("slides-read-previous")
        .unwrap()
        .center();
    visual.simulate_click(previous, Default::default());
    assert_eq!(app.read(|cx| workspace.read(cx).model.page), 1);
    visual.simulate_keystrokes("home left");
    visual.simulate_click(edit.center(), Default::default());
    app.read(|cx| {
        let workspace = workspace.read(cx);
        assert_eq!(workspace.mode(), Mode::Edit);
        assert_eq!(workspace.model.page, 0);
        assert_eq!(workspace.model.selected, vec![0]);
    });
    assert!(visual.debug_bounds("slides-grip-0").is_some());
    assert!(visual.debug_bounds("slides-edit-notes").is_some());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn slide_editor_presentation_restores_mode_window_and_draft() -> Result<()> {
    use gpui_kit::{size, EntityInputHandler, Focusable};

    let app = gpui_kit::TestAppContext::single();
    app.update(|cx| gpui_kit::init(cx));
    for (initial, fullscreen) in [(Mode::Read, false), (Mode::Edit, true)] {
        let deck = mode_fixture();
        let loaded = Loaded::new(deck.clone(), None)?;
        let (source, workspace) = app.update(|cx| {
            gpui_kit::open_window(Default::default(), cx, |window, cx| {
                if initial == Mode::Edit {
                    Workspace::embedded(
                        deck.clone(),
                        Locale::JAPANESE,
                        initial,
                        Some("second"),
                        window,
                        cx,
                    )
                    .unwrap()
                } else {
                    cx.new(|cx| Workspace::new(loaded, Locale::JAPANESE, cx))
                }
            })
        })?;
        app.simulate_window_resize(source, size(px(1040.), px(700.)));
        app.run_until_parked();
        let draft = app.update(|cx| {
            source.update(cx, |_, window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                let draft = workspace.update(cx, |v, cx| {
                    if initial == Mode::Edit {
                        assert_eq!(v.current_section(), Some("second"));
                        assert_eq!(v.model.page, 1);
                        assert!(v.go_to_section("first", window, cx));
                    }
                    v.model.select(0, false);
                    v.start(Field::Notes, window, cx);
                    v.field.as_ref().unwrap().1.clone()
                });
                window.draw(cx).clear(cx);
                draft.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "へんかん", Some(4..4), window, cx);
                });
                workspace.update(cx, |v, cx| {
                    assert!(!v.set_mode(Mode::Read, window, cx));
                    assert!(!v.set_mode(Mode::Present, window, cx));
                    assert!(v.protected());
                    assert_eq!(v.mode(), Mode::Edit);
                });
                draft.update(cx, |input, cx| {
                    input.replace_text_in_range(None, "観測の下書き", window, cx);
                });
                workspace.update(cx, |v, cx| {
                    assert!(v.set_mode(initial, window, cx));
                    assert!(v.set_mode(Mode::Present, window, cx));
                });
                draft
            })
        })?;
        app.run_until_parked();
        let presenter = app.read(|cx| workspace.read(cx).presentation).unwrap();
        let mut visual = gpui_kit::VisualTestContext::from_window(presenter.into(), &app);
        app.update(|cx| {
            presenter.update(cx, |v, window, _| {
                assert!(window.is_fullscreen());
                assert!(v.focus.is_focused(window));
            })
        })?;
        #[cfg(debug_assertions)]
        {
            let stage = visual.debug_bounds("slides-presentation").unwrap();
            let canvas = visual.debug_bounds("slides-canvas").unwrap();
            assert!(
                stage.size.width == canvas.size.width || stage.size.height == canvas.size.height
            );
            for id in [
                "slides-mode-strip",
                "slides-read-navigation",
                "slides-save",
                "slides-edit-notes",
                "slides-grip-0",
            ] {
                assert!(
                    visual.debug_bounds(id).is_none(),
                    "Presentation unexpectedly drew {id}"
                );
            }
        }
        visual.simulate_click(point(px(200.), px(150.)), Default::default());
        assert_eq!(app.read(|cx| workspace.read(cx).model.page), 1);
        visual.simulate_keystrokes("right cmd-d cmd-s delete");
        assert_eq!(app.read(|cx| workspace.read(cx).model.page), 2);
        visual.simulate_keystrokes("escape");
        app.run_until_parked();
        assert!(app.update(|cx| presenter.update(cx, |_, _, _| ())).is_err());
        app.update(|cx| {
            source.update(cx, |_, window, cx| {
                assert_eq!(window.is_fullscreen(), fullscreen);
                assert_eq!(window.viewport_size(), size(px(1040.), px(700.)));
                workspace.update(cx, |v, cx| {
                    assert_eq!(v.mode(), initial);
                    assert_eq!(v.model.page, 2);
                    assert!(v.focus.is_focused(window));
                    assert_eq!(v.current_section(), Some("second"));
                    assert!(v.go_to_section("second", window, cx));
                    assert_eq!(v.model.page, 2);
                    assert!(!v.go_to_section("absent", window, cx));
                    if initial == Mode::Read {
                        assert!(v.set_mode(Mode::Edit, window, cx));
                        assert!(v.field.is_none() && v.protected());
                        assert_eq!(v.model.deck(), &deck);
                        v.finish(window, cx).unwrap();
                        assert_eq!(v.model.page, 2);
                        assert_eq!(v.model.slide().notes, deck.slides[2].notes);
                        assert_eq!(v.model.deck().slides[0].notes, "観測の下書き");
                        v.action(Undo, window, cx).unwrap();
                        assert_eq!(v.model.deck(), &deck);
                        return;
                    }
                    assert!(v.go_to_section("first", window, cx));
                    assert!(v.set_mode(Mode::Edit, window, cx));
                    assert_eq!(v.model.selected, vec![0]);
                    assert_eq!(v.model.deck(), &deck);
                    assert_eq!(&v.field.as_ref().unwrap().1, &draft);
                    assert_eq!(draft.read(cx).value().as_ref(), "観測の下書き");
                    assert!(draft.read(cx).focus_handle(cx).is_focused(window));
                    assert!(v.protected());
                    v.finish(window, cx).unwrap();
                    assert_eq!(v.model.slide().notes, "観測の下書き");
                    v.action(Undo, window, cx).unwrap();
                    assert_eq!(v.model.deck(), &deck);
                });
                window.remove_window();
            })
        })?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn slide_editor_dispatches_selection_keys_and_keeps_text_clipboard_separate() -> Result<()> {
    use gpui_kit::{size, ClipboardItem, EntityInputHandler, Keystroke};

    let mut deck = blank(Locale::JAPANESE);
    deck.slides[0].items = vec![
        deck::Item::new("one", "rect", [100., 200., 100., 80.]),
        deck::Item::new("two", "rect", [260., 300., 120., 80.]),
    ];
    deck.slides.push(deck::Slide::new("second", "別ページ"));
    let loaded = Loaded::new(deck, None)?;
    let app = gpui_kit::TestAppContext::single();
    let (handle, workspace) = app.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(Default::default(), cx, |_, cx| {
            cx.new(|cx| Workspace::new(loaded, Locale::JAPANESE, cx))
        })
    })?;
    let dispatch = |window: &mut Window, cx: &mut App, key: &'static str| {
        window.draw(cx).clear(cx);
        window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
    };
    #[cfg(debug_assertions)]
    let mut visual = gpui_kit::VisualTestContext::from_window(handle, &app);
    for (width, page) in [(1200., 0), (420., 1)] {
        app.simulate_window_resize(handle, size(px(width), px(680.)));
        app.run_until_parked();
        app.update(|cx| {
            handle.update(cx, |_, w, cx| {
                workspace.update(cx, |v, cx| {
                    v.focus.focus(w, cx);
                    if page > 0 {
                        v.model.apply(Go(page)).unwrap();
                    }
                    cx.notify();
                });
                if page == 0 {
                    cx.write_to_clipboard(ClipboardItem::new_string("文字用".into()));
                    for key in ["cmd-a", "cmd-g", "ctrl-c", "right", "shift-up"] {
                        dispatch(w, cx, key);
                    }
                    let slide = workspace.read(cx).model.slide();
                    assert_eq!((slide.items[0].x, slide.items[0].y), (101., 190.));
                    assert!(!slide.items[0].group.is_empty());
                    assert_eq!(slide.items[0].group, slide.items[1].group);
                    dispatch(w, cx, "cmd-z");
                    assert_eq!(workspace.read(cx).model.slide().items[0].y, 200.);
                    dispatch(w, cx, "ctrl-y");
                    assert_eq!(workspace.read(cx).model.slide().items[0].y, 190.);
                    dispatch(w, cx, "cmd-a");
                    dispatch(w, cx, "cmd-shift-g");
                    assert!(workspace.read(cx).model.slide().items[0].group.is_empty());
                    dispatch(w, cx, "cmd-d");
                    assert_eq!(workspace.read(cx).model.slide().items.len(), 4);
                    dispatch(w, cx, "cmd-z");
                    dispatch(w, cx, "cmd-shift-z");
                    assert_eq!(workspace.read(cx).model.page, 0);
                    assert_eq!(workspace.read(cx).model.slide().items.len(), 4);
                } else {
                    dispatch(w, cx, "cmd-v");
                    let slide = workspace.read(cx).model.slide();
                    assert_eq!(slide.items.len(), 2);
                    assert_eq!((slide.items[0].x, slide.items[0].y), (100., 200.));
                    assert!(!slide.items[0].group.is_empty());
                    assert_eq!(slide.items[0].group, slide.items[1].group);
                    w.draw(cx).clear(cx);
                }
            })
        })?;
        #[cfg(debug_assertions)]
        {
            let controls = [
                "slides-copy-objects",
                "slides-paste-objects",
                "slides-duplicate-objects",
                "slides-select-all",
                "slides-group",
                "slides-ungroup",
                "slides-undo",
                "slides-redo",
                "slides-nudge-left",
                "slides-nudge-up",
                "slides-nudge-down",
                "slides-nudge-right",
            ];
            let mut previous: Option<gpui_kit::Bounds<Pixels>> = None;
            for id in controls {
                let bounds = visual
                    .debug_bounds(id)
                    .unwrap_or_else(|| panic!("Missing {id}"));
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= px(width),
                    "{id}: {bounds:?}"
                );
                if let Some(b) = previous {
                    assert!(
                        bounds.top() >= b.bottom() || bounds.left() >= b.right(),
                        "{id}: {bounds:?}"
                    );
                }
                previous = Some(bounds);
            }
            if page == 1 {
                visual.simulate_click(previous.unwrap().center(), Default::default());
                app.update(|cx| {
                    let v = workspace.read(cx);
                    assert_eq!(v.model.page, 1);
                    assert_eq!(v.model.slide().items[0].x, 101.);
                });
            }
        }
        if page == 1 {
            app.update(|cx| {
                handle.update(cx, |_, w, cx| {
                    assert_eq!(
                        cx.read_from_clipboard().unwrap().text().as_deref(),
                        Some("文字用")
                    );

                    let before = workspace.read(cx).model.deck().clone();
                    let input = workspace.update(cx, |v, cx| {
                        v.start(Field::Notes, w, cx);
                        v.field.as_ref().unwrap().1.clone()
                    });
                    dispatch(w, cx, "cmd-v");
                    assert_eq!(input.read(cx).value().as_ref(), "文字用");
                    for key in ["cmd-a", "cmd-c", "left", "cmd-z"] {
                        dispatch(w, cx, key);
                    }
                    assert!(input.read(cx).value().is_empty());
                    input.update(cx, |i, cx| {
                        i.replace_and_mark_text_in_range(None, "へんかん", Some(4..4), w, cx)
                    });
                    for key in ["cmd-d", "cmd-g", "cmd-s"] {
                        dispatch(w, cx, key);
                    }
                    let v = workspace.read(cx);
                    assert_eq!(v.model.deck(), &before);
                    assert!(v.field.is_some());
                    assert!(!v.busy);
                    assert_eq!(
                        v.notice.as_deref(),
                        Some("スライドの操作に失敗しました。 先に文字の変換を確定してください。")
                    );
                })
            })?;
        }
    }
    Ok(())
}

// AppKit is restricted to the main thread. Exercise GPUI with the isolated
// test dispatcher and native input handler, following the study bridge tests.
#[cfg(target_os = "macos")]
#[test]
fn slide_editor_native_input_save_and_draft_guard() -> Result<()> {
    use gpui_kit::{size, EntityInputHandler, Focusable, MouseDownEvent};
    let app = gpui_kit::TestAppContext::single();
    let root = tempfile::tempdir()?;
    let target = root.path().join("typed.slides.json");
    let loaded = Loaded::new(sample()?.deck().clone(), None)?;
    let (handle, workspace) = app.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(Default::default(), cx, |_, cx| {
            cx.new(|cx| Workspace::new(loaded, Locale::JAPANESE, cx))
        })
    })?;
    app.simulate_window_resize(handle, size(px(1200.), px(780.)));
    app.update(|cx| {
        handle.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            // TestPlatform can exercise the input handler without an AppKit
            // main thread. Real Metal capture uses the study-window-check entry.
            match window.render_to_image() {
                Ok(image) => assert!(image.width() > 0 && image.height() > 0),
                Err(e) => assert!(e.to_string().contains("no HeadlessRenderer"), "{e}"),
            }
            workspace.update(cx, |v, cx| {
                v.press(
                    0,
                    false,
                    &MouseDownEvent {
                        click_count: 2,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            workspace.update(cx, |v, cx| {
                let input = v.field.as_ref().unwrap().1.clone();
                assert!(input.read(cx).focus_handle(cx).is_focused(window));
                input.update(cx, |i, cx| {
                    i.replace_and_mark_text_in_range(None, "かんそく", Some(4..4), window, cx)
                });
                assert!(v.finish(window, cx).is_err());
                assert!(v.protected());
                input.update(cx, |i, cx| {
                    i.replace_text_in_range(None, "観測", window, cx)
                });
                v.finish(window, cx).unwrap();
                assert_eq!(v.model.value(Field::Text), "観測");
                v.exit(window, cx);
            });
        })
    })?;
    app.simulate_prompt_answer(Locale::JAPANESE.text("slides-stay"));
    app.run_until_parked();
    app.simulate_window_resize(handle, size(px(420.), px(680.)));
    app.update(|cx| {
        handle.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            workspace.update(cx, |v, cx| {
                assert!(v.protected() && !v.busy);
                v.save(Format::Json, false, cx);
            });
        })
    })?;
    app.simulate_new_path_selection(|_| Some(target.clone()));
    app.run_until_parked();
    app.update(|cx| assert!(!workspace.read(cx).protected()));
    assert_eq!(storage::local(target)?.0.slides[0].items[0].text, "観測");
    Ok(())
}

#[test]
fn slide_editor_arrow_rotation_geometry_and_history() -> Result<()> {
    for (angle, expected) in [(0., (50., 0.)), (90., (0., 50.)), (180., (-50., 0.)), (270., (0., -50.))] {
        let points = view::arrow_points(100., 20., angle);
        assert!((points[3].0 - expected.0).abs() < 1e-9);
        assert!((points[3].1 - expected.1).abs() < 1e-9);
        for (x, y) in points {
            assert!(x.abs() <= 100_f64.hypot(20.) / 2.);
            assert!(y.abs() <= 100_f64.hypot(20.) / 2.);
        }
    }
    let mut m = Model::new(blank(Locale::JAPANESE), true)?;
    m.apply(Insert("arrow"))?;
    m.apply(RotateArrow)?;
    assert_eq!(m.first().unwrap().rotate, 90.);
    m.apply(Undo)?;
    assert_eq!(m.slide().items[0].rotate, 0.);
    m.apply(Redo)?;
    assert_eq!(m.slide().items[0].rotate, 90.);
    Ok(())
}
