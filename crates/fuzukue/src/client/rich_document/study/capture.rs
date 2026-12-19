use std::{cell::Cell, ffi::OsStr};

use super::*;

pub(super) struct Capture {
    pub(super) pdf_ready: Cell<bool>,
    pub(super) missing: bool,
}

pub(super) fn configure(mut state: State) -> State {
    if state.path.is_some()
        || std::env::args_os().nth(1).as_deref() != Some(OsStr::new("--study-window-check"))
    {
        return state;
    }
    let case = match std::env::var("FUZUKUE_SHOT_DOCUMENT_MODES").as_deref() {
        Ok("missing") => "missing".into(),
        Ok(_) => "compare-pdf".into(),
        Err(_) => std::env::var("FUZUKUE_STUDY_CHECK").unwrap_or_default(),
    };
    match case.as_str() {
        "material" => state.progress.mode = Mode::Material,
        "pdf" | "missing" => state.progress.mode = Mode::Pdf,
        "compare-pdf" => state.progress.show_pdf = true,
        _ => return state,
    }
    let missing = case == "missing";
    if let Some(index) = missing
        .then(|| {
            state
                .study
                .sections
                .iter()
                .position(|section| section.id == "evening")
        })
        .flatten()
    {
        state.select(index);
    }
    state.capture = Some(Capture {
        pdf_ready: Cell::new(false),
        missing,
    });
    state
}

pub(super) fn pdf_view(locale: Locale, cx: &mut Context<Viewer>) -> Entity<Viewer> {
    let bytes = fuzukue_reading::deck_export::pdf(include_str!(
        "../../../../../../tests/fixtures/study-reader/pages.slides.json"
    ))
    .expect("render the synthetic study capture fixture");
    let theme = cx.theme();
    let style = gpui_pdf::PdfStyle {
        bg: theme.muted,
        border: theme.border,
        placeholder_bg: theme.secondary,
        placeholder_fg: theme.muted_foreground,
        header_fg: theme.foreground,
        header_muted: theme.muted_foreground,
    };
    let pdf = cx.new(|cx| {
        PdfView::from_bytes(
            "source.pdf".into(),
            bytes,
            Rc::new(move || style),
            Rc::new(|| 1.),
            cx,
        )
    });
    pdf.update(cx, |pdf, cx| pdf.set_fixed_locale(locale, cx));
    cx.new(|_| {
        let mut viewer = Viewer::remote(
            "127.0.0.1:1".parse().unwrap(),
            DocumentFile {
                id: "study-capture".into(),
                locator: DocumentLocator {
                    toryo_id: "study-capture".into(),
                    root_id: "fixture".into(),
                    relative_path: "source.pdf".into(),
                },
            },
            locale,
            px(0.),
        );
        viewer.read_only = true;
        viewer.remote.as_mut().unwrap().pdf = Some(pdf);
        viewer
    })
}
