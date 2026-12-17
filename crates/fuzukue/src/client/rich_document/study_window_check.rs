//! Isolated macOS Metal capture. No client startup, document watcher or live profile.
use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

use anyhow::{ensure, Context as _, Result};
use gpui_kit::{px, size, AppContext as _, Bounds, WindowBounds, WindowOptions};

use super::Viewer;

pub(crate) fn run(png: PathBuf) -> Result<()> {
    ensure!(
        png.extension().is_some_and(|e| e == "png") && !png.try_exists()?,
        "Choose a new .png path"
    );
    #[cfg(feature = "study-window-check")]
    if let Ok(scene) = std::env::var("FUZUKUE_SHOT_DOCUMENT_DOCK") {
        return crate::document_dock::native::capture(png, scene);
    }
    #[cfg(feature = "study-window-check")]
    if let Some(mode) = std::env::var_os("FUZUKUE_SHOT_DOCUMENT_MODES") {
        return super::study::document_modes::capture(png, mode.to_string_lossy().into_owned());
    }
    if std::env::var_os("FUZUKUE_SHOT_SLIDES").is_some() {
        return crate::files_tab::slide_editor::capture(png);
    }
    let fixture = tempfile::tempdir()?;
    let path = fixture.path().join("garden-pdf.study.md");
    let source = include_str!("../../../../../tests/fixtures/study-reader/garden-pdf.study.md");
    let viewer = Viewer::from_source(path, px(0.), source.into());
    ensure!(
        viewer.study.is_some(),
        "Fixture did not open in the study reader"
    );
    capture(
        png,
        |_| viewer,
        |viewer, window| {
            viewer
                .study
                .as_ref()
                .is_some_and(|s| s.panes_ready(viewer.reader_wide(window)))
        },
    )
}

pub(crate) fn capture<V: gpui_kit::Render + 'static>(
    png: PathBuf,
    build: impl FnOnce(&mut gpui_kit::Context<V>) -> V + 'static,
    ready: fn(&V, &mut gpui_kit::Window) -> bool,
) -> Result<()> {
    capture_flow(png, build, move |view, window, cx| {
        Ok(if ready(view.read(cx), window) {
            Frame::Here
        } else {
            Frame::Wait
        })
    })
}

pub(crate) enum Frame {
    Wait,
    Here,
    #[cfg(feature = "study-window-check")]
    Stage(gpui_kit::AnyWindowHandle),
}

pub(crate) fn capture_flow<V: gpui_kit::Render + 'static>(
    png: PathBuf,
    build: impl FnOnce(&mut gpui_kit::Context<V>) -> V + 'static,
    step: impl FnMut(&gpui_kit::Entity<V>, &mut gpui_kit::Window, &mut gpui_kit::App) -> Result<Frame>
        + 'static,
) -> Result<()> {
    capture_window(png, move |_, cx| build(cx), step)
}

pub(crate) fn capture_window<V: gpui_kit::Render + 'static>(
    png: PathBuf,
    build: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::Context<V>) -> V + 'static,
    mut step: impl FnMut(&gpui_kit::Entity<V>, &mut gpui_kit::Window, &mut gpui_kit::App) -> Result<Frame>
        + 'static,
) -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        eprintln!("Timed out waiting for the study window");
        std::process::exit(1);
    });
    let result = Rc::new(RefCell::new(None));
    let completed = result.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1200.), px(780.)),
                ))),
                ..Default::default()
            };
            let (handle, view) = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("fuzukue study window check");
                cx.new(|cx| build(window, cx))
            })
            .expect("open native study window");
            cx.activate(true);
            cx.spawn(async move |cx| {
                let capture: Result<()> = async {
                    for _ in 0..100 {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        let image = cx.update(|cx| {
                            handle.update(cx, |_, window, cx| {
                                let frame = match step(&view, window, cx)? {
                                    Frame::Wait => return Ok(None),
                                    Frame::Here => window.render_to_image(),
                                    #[cfg(feature = "study-window-check")]
                                    Frame::Stage(stage) => {
                                        stage.update(cx, |_, stage, _| stage.render_to_image())?
                                    }
                                }
                                .context("Read the Metal study frame")?;
                                Ok::<_, anyhow::Error>(Some(frame))
                            })
                        })??;
                        if let Some(frame) = image {
                            let mut file = tempfile::NamedTempFile::new_in(
                                std::path::absolute(&png)?
                                    .parent()
                                    .context("Missing PNG directory")?,
                            )?;
                            frame.write_to(&mut file, image::ImageFormat::Png)?;
                            file.persist_noclobber(&png)?;
                            println!("{}", png.display());
                            return Ok(());
                        }
                    }
                    anyhow::bail!("Window did not finish layout")
                }
                .await;
                *completed.borrow_mut() = Some(capture);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    result
        .take()
        .context("Study window closed before capture")?
}
