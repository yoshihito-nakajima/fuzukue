use super::*;
use anyhow::{Context as _, Result};

pub(in crate::rich_document) fn capture(png: PathBuf, mode: String) -> Result<()> {
    use crate::rich_document::study_window_check::{capture_flow, Frame};
    let target = match mode.as_str() {
        "pdf" => Surface::Pdf,
        "material" => Surface::Material,
        "edit" => Surface::Edit,
        "compare" | "missing" | "present" | "return" => Surface::Compare,
        _ => anyhow::bail!("FUZUKUE_SHOT_DOCUMENT_MODES must be pdf, material, compare, edit, present, return or missing"),
    };
    let source =
        include_str!("../../../../../../../tests/fixtures/study-reader/garden-pdf.study.md");
    let narrow = std::env::var_os("FUZUKUE_SHOT_DOCUMENT_NARROW").is_some();
    let mut phase = 0;
    capture_flow(
        png,
        move |_| Viewer::from_source("garden-pdf.study.md".into(), px(0.), source.into()),
        move |viewer, window, cx| {
            if narrow && window.viewport_size().width > px(420.) {
                window.resize(gpui_kit::size(px(420.), px(780.)));
                return Ok(Frame::Wait);
            }
            if phase == 0 {
                viewer.update(cx, |v, cx| {
                    v.choose_surface(Surface::Edit, window, cx);
                    v.create_material(window, cx);
                    let workspace = v
                        .modes
                        .deck
                        .as_ref()
                        .context("Failed to create fixture deck")?;
                    workspace.update(cx, |w, cx| w.prepare_capture(cx))?;
                    v.choose_surface(target, window, cx);
                    Ok::<_, anyhow::Error>(())
                })?;
                phase = 1;
                return Ok(Frame::Wait);
            }
            let v = viewer.read(cx);
            let deck = v.modes.deck.as_ref().context("Lost fixture deck")?.read(cx);
            if phase == 2 {
                let Some(handle) = deck.stage_window() else {
                    return Ok(Frame::Wait);
                };
                if !handle.update(cx, |_, w, _| w.is_simple_fullscreen())? {
                    return Ok(Frame::Wait);
                }
                if mode == "present" {
                    return Ok(Frame::Stage(handle));
                }
                handle.update(cx, |_, w, cx| {
                    w.dispatch_keystroke(gpui_kit::Keystroke::parse("escape").unwrap(), cx);
                })?;
                phase = 3;
                return Ok(Frame::Wait);
            }
            if v.modes.surface != target
                || deck.mode() == Slides::Present
                || (target != Surface::Pdf && !deck.layout_ready())
            {
                return Ok(Frame::Wait);
            }
            if matches!(target, Surface::Pdf | Surface::Compare)
                && !v
                    .study
                    .as_ref()
                    .is_some_and(|s| s.panes_ready(v.reader_wide(window)))
            {
                return Ok(Frame::Wait);
            }
            if phase == 1 && matches!(mode.as_str(), "present" | "return") {
                viewer.update(cx, |v, cx| v.choose_surface(Surface::Present, window, cx));
                phase = 2;
                return Ok(Frame::Wait);
            }
            Ok(Frame::Here)
        },
    )
}
