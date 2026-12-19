use std::fmt::Write as _;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{line, Reading, Rights};

/// A plain-text annotation and its locator within the cited source.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CitedText {
    pub text: String,
    pub locator: String,
}

impl CitedText {
    pub fn validate(&self) -> Result<()> {
        line(&self.text)?;
        line(&self.locator)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotationKind {
    Context,
    Observation,
    Interpretation,
    SpeakerNote,
}

pub struct PanelField<'a> {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: AnnotationKind,
    pub reading: &'a Reading<CitedText>,
}

macro_rules! details {
    ($($field:ident : $label:literal => $kind:ident),+ $(,)?) => {
        /// Reading notes for a figure or table panel, with a search trail.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct Panel {
            pub search: String,
            $(#[serde(default)] pub $field: Reading<CitedText>,)+
        }

        impl Panel {
            pub fn fields(&self) -> impl Iterator<Item = PanelField<'_>> {
                [$(PanelField {
                    key: stringify!($field),
                    label: $label,
                    kind: AnnotationKind::$kind,
                    reading: &self.$field,
                },)+].into_iter()
            }
        }
    };
}

details! {
    question: "何を確かめたいのか" => Context,
    purpose: "この図の役割" => Context,
    groups: "どの群を比べるか" => Context,
    x_axis: "横軸" => Context,
    y_axis: "縦軸" => Context,
    values: "読み取れる値" => Context,
    units: "単位" => Context,
    symbols: "点・線・記号の意味" => Context,
    color_key: "色の意味" => Context,
    scale_reference: "尺度と基準" => Context,
    normalization: "何を基準に補正したか" => Context,
    sample_size: "標本数" => Context,
    statistics: "統計と誤差の読み方" => Context,
    cutoffs: "判定の境界" => Context,
    methods: "Methods で確かめたこと" => Context,
    results: "Results で確かめたこと" => Context,
    legend: "図の説明" => Context,
    supplement_figure: "補足図" => Context,
    supplement_table: "補足表" => Context,
    supplement_row: "補足表の行" => Context,
    observation: "図から直接わかること" => Observation,
    interpretation: "著者の解釈" => Interpretation,
    limitations: "ここからは言えないこと" => Context,
    oral: "口頭で伝えるなら" => SpeakerNote,
}

impl Panel {
    /// Check the search trail and every observed annotation's content and locator.
    pub fn validate(&self) -> Result<()> {
        line(&self.search)?;
        for detail in self.fields().filter_map(|field| field.reading.observed()) {
            detail.validate()?;
        }
        Ok(())
    }

    /// Render validated notes as plain text, subject to verification and rights.
    pub fn display(&self, verified: bool, rights: Rights) -> Option<String> {
        if !verified {
            return None;
        }
        let mut body = format!("確認した範囲と手順　{}", self.search);
        for field in self.fields() {
            if field.kind == AnnotationKind::SpeakerNote && !rights.may_reproduce(verified) {
                continue;
            }
            let detail = field
                .reading
                .show(|d| format!("{} ［{}］", d.text, d.locator));
            write!(body, "\n{}　{detail}", field.label).unwrap();
        }
        Some(body)
    }
}
