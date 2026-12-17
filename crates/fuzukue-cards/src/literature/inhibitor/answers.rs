//! Optional v1 answer sheet. Resolve references once for both the plan and the two readers.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use super::super::evidence::{line, present, CitedText, Reading};
use super::assessment::Assessment;
use super::model::*;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Answers {
    paper: Paper,
    observations: Observations,
    discussion: Discussion,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Paper {
    experiment: Reading<Note>,
    comparison: Reading<Note>,
    mediator: Reading<Note>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Note {
    text: String,
    evidence: Vec<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Observations {
    test_id: Reading<String>,
    analysis_source: Reading<String>,
    plate: Reading<String>,
    density: Finding,
    death: Finding,
    evaluability: Reading<Evaluation>,
    myog: Finding,
    mhc: Finding,
    g: Finding,
    d: Finding,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evaluation {
    evaluable: bool,
    text: String,
    locator: String,
}

// A reported negative test, an absent row, and an explicit lack of measurement
// are different statements. Each requires its own trail, never a guessed value.
#[derive(Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Finding {
    Observed {
        value: CitedText,
        outcome: Option<String>,
        direction: Option<Direction>,
    },
    NotSignificant {
        locator: String,
    },
    Unlisted {
        locator: String,
    },
    NoData {
        locator: String,
    },
    NotMeasured {
        locator: String,
    },
    Unreported {
        locator: String,
    },
    NotApplicable {},
    NotChecked {},
}

impl Default for Finding {
    fn default() -> Self {
        Self::NotChecked {}
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Discussion {
    g: Reading<Comparison>,
    d: Reading<Comparison>,
    growth: Reading<Note>,
    density: Reading<Note>,
    stress: Reading<Note>,
    other_targets: Reading<Note>,
    distinguishers: Reading<Note>,
    unknowns: Reading<Note>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Comparison {
    prediction: Endpoint,
    reasoning: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Endpoint {
    Mrna,
    Phenotype,
}

#[derive(Default)]
pub(super) struct AnswerReport {
    pub status: BTreeMap<String, &'static str>,
    pub paper: String,
    pub observations: String,
    pub discussion: String,
}

fn state<T>(reading: &Reading<T>) -> &'static str {
    match reading {
        Reading::Observed { .. } => "observed",
        Reading::Unreported => "unreported",
        Reading::NotApplicable => "not_applicable",
        Reading::NotChecked => "not_checked",
    }
}

impl Finding {
    fn describe(&self) -> Result<(&'static str, String)> {
        let (code, label, locator) = match self {
            Self::Observed {
                value,
                outcome,
                direction,
            } => {
                value.validate()?;
                let detail = match (outcome, direction) {
                    (Some(outcome), Some(direction)) => {
                        line(outcome)?;
                        format!(
                            "（{outcome}・{}）",
                            match direction {
                                Direction::NoClearChange => "明確な変化を読み取れず",
                                _ => direction.label(),
                            }
                        )
                    }
                    (None, None) => String::new(),
                    _ => anyhow::bail!("record outcome and direction together"),
                };
                return Ok((
                    "observed",
                    format!("{}{} ［{}］", value.text, detail, value.locator),
                ));
            }
            Self::NotSignificant { locator } => ("not_significant", "NS（有意差なし）", locator),
            Self::Unlisted { locator } => ("unlisted", "確認した一覧に掲載なし", locator),
            Self::NoData { locator } => ("no_data", "データなし", locator),
            Self::NotMeasured { locator } => ("not_measured", "未測定と明記", locator),
            Self::Unreported { locator } => ("unreported", "確認範囲に記載なし", locator),
            Self::NotApplicable {} => return Ok(("not_applicable", "該当なし".into())),
            Self::NotChecked {} => return Ok(("not_checked", "未確認".into())),
        };
        line(locator)?;
        Ok((code, format!("{label} ［{locator}］")))
    }
}

impl Observations {
    fn fields(&self) -> [(&'static str, &'static str, &Finding); 6] {
        [
            ("density", "細胞密度", &self.density),
            ("death", "細胞死", &self.death),
            ("myog", "Myog", &self.myog),
            ("mhc", "MHC", &self.mhc),
            ("g", "G", &self.g),
            ("d", "D", &self.d),
        ]
    }

    fn traced(&self) -> bool {
        self.test_id.observed().is_some()
            && self.analysis_source.observed().is_some()
            && self.plate.observed().is_some()
    }

    fn write(&self, report: &mut AnswerReport) -> Result<()> {
        let body = &mut report.observations;
        body.push_str("報告書 02　今回の観察と評価の可否");
        for (key, label, reading) in [
            ("test_id", "試験 ID", &self.test_id),
            ("analysis_source", "解析元", &self.analysis_source),
            ("plate", "プレート", &self.plate),
        ] {
            if let Some(value) = reading.observed() {
                line(value)?;
            }
            report
                .status
                .insert(format!("observations.{key}"), state(reading));
            write!(body, "\n{label}　{}", reading.show_value(String::clone))?;
        }
        if !self.traced() {
            body.push_str("\n観察の出所に不足あり。以下は入力記録に限り、予想との照合は保留。");
        }
        for (key, label, finding) in self.fields() {
            let (status, detail) = finding.describe()?;
            report.status.insert(format!("observations.{key}"), status);
            write!(body, "\n{label}　{detail}")?;
        }
        if let Some(e) = self.evaluability.observed() {
            line(&e.text)?;
            line(&e.locator)?;
        }
        let evaluation = self.evaluability.show_value(|e| {
            let verdict = if e.evaluable {
                "評価可"
            } else {
                "評価不可"
            };
            format!("{verdict}。{} ［{}］", e.text, e.locator)
        });
        write!(body, "\n評価の可否（入力者の判断）　{evaluation}")?;
        report.status.insert(
            "observations.evaluability".into(),
            state(&self.evaluability),
        );
        body.push_str("\nG・D は入力の記号のまま扱う。一覧への非掲載やデータの欠落から未測定とは判断できず、NS も変化がないことの証明にはならない。");
        Ok(())
    }
}

impl Answers {
    pub fn compile(
        &self,
        case: &Case,
        index: &EvidenceIndex<'_>,
        assessment: &Assessment<'_>,
    ) -> Result<AnswerReport> {
        let mut report = AnswerReport::default();
        let mediator_ready = self.write_paper(case, index, assessment, &mut report)?;
        self.observations.write(&mut report)?;
        self.write_discussion(case, index, assessment, mediator_ready, &mut report)?;
        Ok(report)
    }

    fn write_paper(
        &self,
        case: &Case,
        index: &EvidenceIndex<'_>,
        assessment: &Assessment<'_>,
        report: &mut AnswerReport,
    ) -> Result<bool> {
        let primary = assessment.selection.primary.as_ref();
        for (scope, conditions) in [
            ("current", Some(&case.current)),
            ("paper", primary.map(|p| &p.exp.conditions)),
        ] {
            for row in assessment.current.iter() {
                let cited = conditions.is_some_and(|c| c.citation(row.key).is_some());
                report.status.insert(
                    format!("{scope}.citations.{}", row.key),
                    if cited { "cited" } else { "not_checked" },
                );
            }
        }
        let paper = &mut report.paper;
        paper.push_str("問い01　先行実験の実測と今回への適用");
        for (key, label, found) in [
            (
                "pmid",
                "PMID",
                primary.and_then(|p| present(&p.source.pmid)).is_some(),
            ),
            (
                "doi",
                "DOI",
                primary.and_then(|p| present(&p.source.doi)).is_some(),
            ),
            (
                "figure",
                "Figure",
                primary
                    .is_some_and(|p| p.evidence().any(|e| present(&e.location.figure).is_some())),
            ),
            (
                "methods",
                "Methods",
                primary.is_some_and(|p| present(&p.anchor.location.methods).is_some()),
            ),
        ] {
            report.status.insert(
                format!("paper.{key}"),
                if found { "observed" } else { "not_checked" },
            );
            if !found {
                write!(paper, "\n{label}　未確認")?;
            }
        }
        for step in [Step::TargetActivity, Step::Pathway, Step::Differentiation] {
            let ids = primary
                .into_iter()
                .flat_map(|p| p.evidence())
                .filter(|e| e.strength == Strength::Direct && e.measure == step.measure())
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>();
            let status = if ids.is_empty() {
                "not_checked"
            } else {
                "observed"
            };
            report
                .status
                .insert(format!("paper.{}", step.key()), status);
            let trace = if ids.is_empty() {
                "直接測定は未確認".into()
            } else {
                ids.join("、")
            };
            write!(paper, "\n{}　{trace}", step.measure().label())?;
        }

        let mut mediator_ready = false;
        for (key, label, reading) in [
            ("experiment", "先行実験の要点", &self.paper.experiment),
            (
                "comparison",
                "今回との共通点・相違点",
                &self.paper.comparison,
            ),
            (
                "mediator",
                "mRNA の変化を仲介する因子（仮説）",
                &self.paper.mediator,
            ),
        ] {
            let mut status = state(reading);
            let mut detail = reading.show_value(Note::display);
            if let Some(note) = reading.observed() {
                let supported = note.supported(index, assessment, None)?;
                let applicable = if key == "mediator" {
                    mediator_ready = supported
                        && assessment.mrna_ready
                        && case.report.mrna.as_ref().is_some_and(|p| p.gene.is_some())
                        && assessment.links[&Step::Pathway].link.is_some_and(|link| {
                            note.evidence.iter().any(|id| {
                                link.evidence.contains(id)
                                    && index[id.as_str()].1.measure == Measure::Pathway
                            })
                        });
                    mediator_ready
                } else {
                    supported
                };
                if !applicable {
                    status = "held";
                    detail = "保留（主比較の直接根拠または予想との接続が不足）".into();
                }
            }
            report.status.insert(format!("paper.{key}"), status);
            write!(paper, "\n{label}　{detail}")?;
        }

        Ok(mediator_ready)
    }

    fn write_discussion(
        &self,
        case: &Case,
        index: &EvidenceIndex<'_>,
        assessment: &Assessment<'_>,
        mediator_ready: bool,
        report: &mut AnswerReport,
    ) -> Result<()> {
        let obs = &self.observations;
        let discussion = &mut report.discussion;
        discussion.push_str("報告書 03　予想と観察の照合");
        for (key, label, finding, reading) in [
            ("g", "G", &obs.g, &self.discussion.g),
            ("d", "D", &obs.d, &self.discussion.d),
        ] {
            let (status, detail) = if let Some(comparison) = reading.observed() {
                line(&comparison.reasoning)?;
                let result = if !obs.traced() {
                    Err("試験 ID・解析元・プレートの確認が必要")
                } else if !obs.evaluability.observed().is_some_and(|e| e.evaluable) {
                    Err("評価可と確認できない")
                } else if !mediator_ready {
                    Err("問い01の予想と仲介因子の根拠が不足")
                } else {
                    comparison.compare(case, assessment, finding)
                };
                match result {
                    Ok(detail) => ("compared", detail),
                    Err(why) => ("held", format!("保留（{why}）")),
                }
            } else {
                (state(reading), reading.show_value(|_| unreachable!()))
            };
            report.status.insert(format!("discussion.{key}"), status);
            write!(discussion, "\n{label}（問い02）　{detail}")?;
        }
        discussion.push_str("\n予想との一致だけで直接作用とは断定できない。増殖・細胞密度・ストレスの変化や他の標的を介した間接効果も区別する必要がある。");
        for (key, label, reading) in [
            ("growth", "増殖を介する可能性", &self.discussion.growth),
            ("density", "密度を介する可能性", &self.discussion.density),
            ("stress", "ストレスを介する可能性", &self.discussion.stress),
            (
                "other_targets",
                "他の標的を介する可能性",
                &self.discussion.other_targets,
            ),
            (
                "distinguishers",
                "説明を切り分ける手掛かり（提案）",
                &self.discussion.distinguishers,
            ),
            ("unknowns", "未解決の点", &self.discussion.unknowns),
        ] {
            let mut status = state(reading);
            let mut detail = reading.show_value(Note::display);
            if let Some(note) = reading.observed() {
                if !note.supported(index, assessment, Some((obs, key == "unknowns")))? {
                    status = "held";
                    detail = "保留（参照先の確認が不足）".into();
                }
            }
            report.status.insert(format!("discussion.{key}"), status);
            write!(discussion, "\n{label}　{detail}")?;
        }
        Ok(())
    }
}

impl Note {
    fn display(&self) -> String {
        format!("{} ［{}］", self.text, self.evidence.join("、"))
    }

    fn supported(
        &self,
        index: &EvidenceIndex<'_>,
        assessment: &Assessment<'_>,
        local: Option<(&Observations, bool)>,
    ) -> Result<bool> {
        line(&self.text)?;
        ensure!(!self.evidence.is_empty(), "answer requires evidence");
        let mut seen = BTreeSet::new();
        let mut supported = true;
        for id in &self.evidence {
            ensure!(seen.insert(id), "duplicate answer evidence");
            if let Some(key) = id.strip_prefix("observations.") {
                let (obs, allow_gaps) = local.context("paper cannot cite current observations")?;
                if key == "evaluability" {
                    supported &= obs.traced() && obs.evaluability.observed().is_some();
                    continue;
                }
                let (_, _, finding) = obs
                    .fields()
                    .into_iter()
                    .find(|(name, _, _)| *name == key)
                    .context("unknown observation reference")?;
                // Missing rows can document a limit, never a positive effect.
                supported &= obs.traced()
                    && match finding {
                        Finding::Observed { .. } => true,
                        Finding::NotChecked {} | Finding::NotApplicable {} => false,
                        _ => allow_gaps,
                    };
            } else {
                let (source, e) = index.get(id.as_str()).context("unknown answer evidence")?;
                supported &= assessment.selection.primary.as_ref().is_some_and(|p| {
                    p.exp.comparison.is_some()
                        && p.contains(source, e)
                        && e.strength == Strength::Direct
                });
            }
        }
        Ok(supported)
    }
}

impl Comparison {
    fn compare(
        &self,
        case: &Case,
        assessment: &Assessment<'_>,
        finding: &Finding,
    ) -> Result<String, &'static str> {
        let (prediction, ready, label) = match self.prediction {
            Endpoint::Mrna => (&case.report.mrna, assessment.mrna_ready, "mRNA"),
            Endpoint::Phenotype => (
                &case.report.phenotype,
                assessment.phenotype_ready,
                "分化の表現型",
            ),
        };
        let prediction = prediction.as_ref().filter(|_| ready).ok_or("予想は保留")?;
        let Finding::Observed {
            outcome: Some(outcome),
            direction: Some(direction),
            value,
        } = finding
        else {
            return Err("観察の対象と方向を確認できない");
        };
        if outcome != &prediction.outcome {
            return Err("予想と観察の対象が異なる");
        }
        let directional = |d| matches!(d, Direction::Increase | Direction::Decrease);
        if !directional(prediction.direction) || !directional(*direction) {
            return Err("増減の方向を確定できない");
        }
        let relation = if *direction == prediction.direction {
            "方向が一致"
        } else {
            "方向が異なる"
        };
        Ok(format!(
            "{label}／{outcome}。予想は{}、観察は{} ［{}］。{relation}。{}",
            prediction.direction.label(),
            direction.label(),
            value.locator,
            self.reasoning
        ))
    }
}
