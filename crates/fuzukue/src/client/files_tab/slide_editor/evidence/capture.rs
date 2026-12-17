//! Opt-in native capture, isolated from any client profile and document service.
use super::*;
use crate::rich_document::study_window_check::{capture_flow, Frame};

pub(in super::super) fn capture(png: std::path::PathBuf, scene: String) -> Result<()> {
    let locale = std::env::var("FUZUKUE_HARNESS_LANG")
        .ok()
        .and_then(|s| Locale::supported(&s))
        .unwrap_or(Locale::JAPANESE);
    let narrow = std::env::var_os("FUZUKUE_SHOT_SLIDES_NARROW").is_some();
    let tab = match scene.as_str() {
        "read" | "edit" | "present" => None,
        "figure" | "zoom" | "second" => Some(Tab::Figure),
        "original" => Some(Tab::Original),
        "translation" | "restricted" => Some(Tab::Translation),
        "explanation" | "return" => Some(Tab::Explanation),
        "glossary" => Some(Tab::Glossary),
        _ => anyhow::bail!("Unknown evidence scene"),
    };
    let mode = if scene == "read" {
        Mode::Read
    } else {
        Mode::Edit
    };
    let loaded = Loaded::from_bytes("blue-bay.slides.json", FIXTURE.into())?;
    let mut phase = 0;
    capture_flow(
        png,
        move |cx| {
            let mut editor = Workspace::new(loaded, locale, cx);
            editor.mode = mode;
            editor.model.select(1, false);
            editor
        },
        move |workspace, window, cx| {
            if narrow && window.viewport_size().width > px(420.) {
                window.resize(gpui_kit::size(px(420.), px(780.)));
                return Ok(Frame::Wait);
            }
            let editor = workspace.read(cx);
            if !editor.layout_ready() || (narrow && editor.width > 420.) {
                return Ok(Frame::Wait);
            }
            if phase == 0 {
                workspace.update(cx, |editor, cx| {
                    if scene == "present" {
                        editor.set_mode(Mode::Present, window, cx);
                    }
                    if let Some(tab) = tab {
                        let item = usize::from(scene == "restricted");
                        editor.open_evidence(Some(item), window, cx);
                        editor.show_evidence(usize::from(scene == "second"), tab, window, cx);
                        let popup = editor.popup.as_mut().context("Missing fixture evidence")?;
                        if scene == "zoom" {
                            popup.zoom = 2;
                        }
                    }
                    Ok::<_, anyhow::Error>(())
                })?;
                phase = 1;
                return Ok(Frame::Wait);
            }
            if scene == "present" {
                let Some(stage) = editor.stage_window() else {
                    return Ok(Frame::Wait);
                };
                if !stage.update(cx, |_, w, _| w.is_simple_fullscreen())? {
                    return Ok(Frame::Wait);
                }
                return Ok(Frame::Stage(stage));
            }
            if scene == "return" && phase == 1 {
                window.dispatch_keystroke(gpui_kit::Keystroke::parse("escape").unwrap(), cx);
                phase = 2;
                return Ok(Frame::Wait);
            }
            if scene == "return" {
                ensure!(
                    editor.popup.is_none() && editor.model.selected == [1],
                    "Lost editor state"
                );
            }
            Ok(Frame::Here)
        },
    )
}
