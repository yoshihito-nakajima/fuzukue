use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{ensure, Result};
use serde::Serialize;

use super::assessment::{differing_rows, experiment, fit, Assessment, Gap};
use super::model::*;

const STUDY_LIMIT: usize = 64 * 1024;
const STAGES: [&str; 8] = [
    "今回の実験",
    "製品情報",
    "Background",
    "Citations",
    "関連する基礎研究",
    "実験条件の比較",
    "作用機序と予想",
    "報告書の論点整理",
];

#[derive(Serialize)]
struct Study<'a> {
    version: u8,
    id: &'a str,
    title: &'a str,
    #[serde(skip_serializing_if = "<[Term]>::is_empty")]
    terms: &'a [Term],
    sections: Vec<Section>,
}

#[derive(Serialize)]
struct Section {
    id: String,
    chapter: String,
    title: String,
    source: StudySource,
    lecture: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    translation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
}

#[derive(Serialize)]
struct StudySource {
    title: String,
    location: String,
    rights: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    original: Option<String>,
}

pub(super) fn files(
    name: &str,
    case: &Case,
    index: &EvidenceIndex<'_>,
    assessment: &Assessment<'_>,
) -> Result<BTreeMap<String, String>> {
    let bodies = [
        current(case),
        product(case, index),
        overview(case, Role::Background),
        overview(case, Role::Citation),
        overview(case, Role::Basic),
        comparison(case),
        mechanism(case, index, assessment),
        report(case, index, assessment),
    ];
    let mut files = BTreeMap::new();
    let mut sections = Vec::new();
    for (i, (title, body)) in STAGES.iter().zip(bodies).enumerate() {
        let role = match i {
            1 => Some(Role::Product),
            2 => Some(Role::Background),
            3 => Some(Role::Citation),
            4 => Some(Role::Basic),
            _ => None,
        };
        let stem = format!("{i:02}_{title}");
        let mut md = format!("# {i} {title}\n\n{}\n\n", markdown(&body));
        if let Some(role) = role {
            for source in case.sources.iter().filter(|source| source.role == role) {
                writeln!(
                    md,
                    "## {}\n\n{}\n",
                    markdown(&source.title),
                    markdown(&source_details(source))
                )?;
                for evidence in &source.evidence {
                    let section = evidence_section(source, evidence);
                    writeln!(
                        md,
                        "### {}\n\n{}\n",
                        markdown(&section.title),
                        markdown(&section.lecture)
                    )?;
                    if let (Some(original), Some(translation)) =
                        (&section.source.original, &section.translation)
                    {
                        writeln!(
                            md,
                            "#### 原文\n\n{}\n\n#### 日本語訳\n\n{}\n",
                            markdown(original),
                            markdown(translation)
                        )?;
                    }
                    if let Some(notes) = &section.notes {
                        writeln!(md, "#### 訳注\n\n{}\n", markdown(notes))?;
                    }
                }
            }
        }
        files.insert(format!("{stem}/README.md"), md);
        sections.push(Section {
            id: format!("stage-{i:02}"),
            chapter: format!("第{i}講"),
            title: format!("{i} {title}"),
            source: StudySource {
                title: case.title.clone(),
                location: format!("{stem}/README.md"),
                rights: "入力者による実験記録・要約・論点整理。個別資料は根拠資料の節を参照。"
                    .into(),
                url: None,
                original: None,
            },
            lecture: body,
            translation: None,
            notes: None,
        });
    }
    sections.extend(
        case.sources
            .iter()
            .flat_map(|source| source.evidence.iter().map(|e| evidence_section(source, e))),
    );
    let study = Study {
        version: 1,
        id: name,
        title: &case.title,
        terms: &case.glossary,
        sections,
    };
    let study = format!(
        "```fuzukue-study\n{}\n```\n",
        serde_json::to_string(&study)?
    );
    ensure!(study.len() <= STUDY_LIMIT, "generated study exceeds the native 64 KiB limit; narrow the case or shorten approved passages");
    files.insert(format!("{name}.study.md"), study);
    Ok(files)
}

fn markdown(text: &str) -> String {
    // Preserve literal plain text and paragraph boundaries. Single line breaks
    // use Markdown hard breaks so the conditions read as separate rows.
    text.lines()
        .map(|line| {
            let mut escaped = String::new();
            // Leading spaces in user text cannot turn surrounding metadata into a code block.
            for c in line.trim_start().chars() {
                if c.is_ascii_punctuation() {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            escaped
        })
        .collect::<Vec<_>>()
        .join("  \n")
        .replace("  \n  \n", "\n\n")
}

fn current(case: &Case) -> String {
    let mut body = case.title.clone();
    if let Some(sample) = present(&case.sample_id) {
        write!(body, "\n試料 ID：{sample}").unwrap();
    }
    if let Some(run) = present(&case.run_id) {
        write!(body, "\n実験ラン ID：{run}").unwrap();
    }
    body.push_str("\n\n分化誘導開始を 0 分とする。曝露時間は時刻と区別する。\n\n");
    body.push_str(
        &case
            .current
            .rows()
            .into_iter()
            .map(|row| format!("{}：{}", row.label, row.display))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    write!(
        body,
        "\n刺激との前後関係：{}",
        case.current.relative_to_stimulus()
    )
    .unwrap();
    body
}

fn product(case: &Case, index: &EvidenceIndex<'_>) -> String {
    let show = |value: &str| {
        if value.is_empty() {
            "未確認".to_owned()
        } else {
            value.into()
        }
    };
    let mut body = format!("製品ラベル：{}\n製造元：{}\n表示・検討対象の標的：{}\n\n製造元の記載と研究の根拠を個別にたどる。実験のストック濃度・最終濃度は条件欄に記録した値を用いる。",
        show(&case.product.label), show(&case.product.manufacturer), show(&case.product.target));
    if case.product.claims.is_empty() {
        body.push_str("\n\n製造元の記載に紐づく根拠は未登録。");
    }
    for claim in &case.product.claims {
        let (source, evidence) = index[claim.label_evidence.as_str()];
        let statement = if evidence.verified {
            &claim.statement
        } else {
            "製造元の記載は未確認。"
        };
        write!(
            body,
            "\n\n{statement}\n製造元の根拠：{}",
            trace(source, evidence)
        )
        .unwrap();
        for role in [Role::Background, Role::Citation, Role::Basic] {
            let traces = claim
                .related_evidence
                .iter()
                .map(|id| index[id.as_str()])
                .filter(|(source, _)| source.role == role)
                .map(|(source, evidence)| trace(source, evidence))
                .collect::<Vec<_>>();
            let text = if traces.is_empty() {
                "未登録".into()
            } else {
                traces.join("；")
            };
            write!(body, "\n{}：{text}", role.label()).unwrap();
        }
    }
    body
}

fn source_details(source: &Source) -> String {
    let mut details = vec![
        format!("資料 ID：{}／{}", source.id, source.kind.label()),
        format!(
            "著者：{}／年：{}",
            if source.authors.is_empty() {
                "未確認".into()
            } else {
                source.authors.join("、")
            },
            source
                .year
                .map_or_else(|| "未確認".into(), |year| year.to_string())
        ),
        format!("由来：{}", source.provenance),
        format!("権利：{}", rights(source)),
    ];
    for (label, value) in [
        ("PMID", &source.pmid),
        ("DOI", &source.doi),
        ("URL", &source.url),
    ] {
        if let Some(value) = present(value) {
            details.push(format!("{label}：{value}"));
        }
    }
    details.join("\n")
}

fn overview(case: &Case, role: Role) -> String {
    let sources = case
        .sources
        .iter()
        .filter(|source| source.role == role)
        .map(|source| {
            format!(
                "{} ［{}］\n{}",
                source.title,
                source.id,
                if source.evidence.is_empty() {
                    "根拠箇所は未登録".into()
                } else {
                    format!(
                        "根拠箇所：{}",
                        source
                            .evidence
                            .iter()
                            .map(|e| e.id.as_str())
                            .collect::<Vec<_>>()
                            .join("、")
                    )
                }
            )
        })
        .collect::<Vec<_>>();
    if sources.is_empty() {
        "資料は未登録。".into()
    } else {
        sources.join("\n\n")
    }
}

fn rights(source: &Source) -> String {
    match present(&source.rights_note) {
        Some(note) => format!("{}（{note}）", source.rights.label()),
        None => source.rights.label().into(),
    }
}

fn trace(source: &Source, evidence: &Evidence) -> String {
    let grade = if evidence.verified {
        evidence.strength.label()
    } else {
        "内容未確認"
    };
    format!(
        "［{}／{}］{}、{}（{}・{}）",
        source.id,
        evidence.id,
        source.title,
        evidence.location.display(),
        source.kind.label(),
        grade
    )
}

fn evidence_section(source: &Source, evidence: &Evidence) -> Section {
    let mut lecture = format!(
        "{}\n\n{}\n\n評価対象：{}",
        trace(source, evidence),
        source_details(source),
        evidence.measure.label()
    );
    if let Some(experiment) = experiment(source, evidence) {
        write!(
            lecture,
            "\n実験：{} ［{}］",
            experiment.title, experiment.id
        )
        .unwrap();
    }
    if evidence.verified {
        write!(
            lecture,
            "\n\n要約（入力者の言葉）\n{}",
            present(&evidence.summary).unwrap()
        )
        .unwrap();
    } else {
        lecture.push_str("\n\n本文確認待ち。");
    }
    let (mut original, mut translation, mut notes) = (None, None, None);
    if evidence.may_reproduce(source) {
        if let Some(lecture_notes) = present(&evidence.lecture_notes) {
            write!(lecture, "\n\n講義メモ\n{lecture_notes}").unwrap();
        }
        if !evidence.blocks.is_empty() {
            original = Some(
                evidence
                    .blocks
                    .iter()
                    .map(|block| block.original.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            );
            translation = Some(
                evidence
                    .blocks
                    .iter()
                    .map(|block| block.translation.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            );
            let annotated = evidence
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(i, block)| {
                    present(&block.translation_notes)
                        .map(|note| format!("論証ブロック {}\n{note}", i + 1))
                })
                .collect::<Vec<_>>();
            if !annotated.is_empty() {
                notes = Some(annotated.join("\n\n"));
            }
        }
    }
    let year = source
        .year
        .map_or_else(|| "年未確認".into(), |year| year.to_string());
    let attribution = format!(
        "{}（{}、{}）",
        source.title,
        source.authors.join("、"),
        year
    );
    Section {
        id: format!("evidence-{}", evidence.id),
        chapter: format!("根拠資料／{}", source.role.label()),
        title: format!("{} ［{}］", evidence.measure.label(), evidence.id),
        source: StudySource {
            title: attribution,
            location: evidence.location.display(),
            rights: rights(source),
            url: present(&source.url).map(str::to_owned),
            original,
        },
        lecture,
        translation,
        notes,
    }
}

fn model_comparison(a: &[Row], b: &[Row]) -> &'static str {
    let model = ["species", "tissue", "cell", "cell_model"];
    let pairs = || a.iter().zip(b).filter(|(a, _)| model.contains(&a.key));
    if pairs().any(|(a, b)| a.comparable && b.comparable && a.display != b.display) {
        "モデル条件に差あり"
    } else if pairs().all(|(a, b)| a.comparable && b.comparable) {
        "モデル条件は一致"
    } else {
        "モデル条件は一部未確認"
    }
}

fn drug_comparison(a: &Conditions, b: &Conditions) -> &'static str {
    match (a.drug.observed(), b.drug.observed()) {
        (Some(a), Some(b)) if a == b => "薬剤名は一致",
        (Some(_), Some(_)) => "薬剤名に差あり",
        (Some(_), None) if matches!(b.drug, Reading::NotApplicable) => "文献実験の薬剤は該当なし",
        _ => "薬剤の一致は未確認",
    }
}

fn comparison(case: &Case) -> String {
    let mut body = String::from("時刻は分化誘導開始を 0 分とする。負の値は誘導前、正の値は誘導後。曝露時間は長さ。\n比較は入力値の表記に基づく。洗浄・除去や継続曝露は、それぞれの記録を参照。");
    let current = case.current.rows();
    let mut count = 0;
    for source in &case.sources {
        for exp in &source.experiments {
            count += 1;
            let paper = exp.conditions.rows();
            let assessed = fit(&case.current, exp);
            write!(
                body,
                "\n\n{} ［{}／{}］\n{}。{}。適用評価：{}。",
                exp.title,
                source.id,
                exp.id,
                model_comparison(&current, &paper),
                drug_comparison(&case.current, &exp.conditions),
                assessed.label()
            )
            .unwrap();
            if let Some(reason) = present(&exp.fit_reason) {
                write!(body, "\n入力時の適用評価：{}。{reason}", exp.fit.label()).unwrap();
            }
            let differing = differing_rows(&current, &paper)
                .map(|(a, _)| a.key)
                .collect::<Vec<_>>();
            for (a, b) in current.iter().zip(paper) {
                let relation = if differing.contains(&a.key) {
                    "差あり"
                } else if a.comparable && b.comparable {
                    "共通"
                } else {
                    "比較保留"
                };
                write!(
                    body,
                    "\n{}：今回 {} ／ 文献 {} ［{relation}］",
                    a.label, a.display, b.display
                )
                .unwrap();
            }
            write!(
                body,
                "\n刺激との前後関係：今回 {} ／ 文献 {}",
                case.current.relative_to_stimulus(),
                exp.conditions.relative_to_stimulus()
            )
            .unwrap();
        }
    }
    if count == 0 {
        body.push_str("\n\n比較できる文献実験は未登録。");
    }
    body
}

fn mechanism(case: &Case, index: &EvidenceIndex<'_>, assessment: &Assessment<'_>) -> String {
    let mut body = String::from("報告書 01 の根拠の連鎖\n製品表示、標的活性、下流応答、タンパク質、転写、mRNA 量、分化の表現型はそれぞれ測定・記載の対象が異なる。根拠の強さは各資料内の測定と今回への適用で個別に示す。");
    for step in Step::ORDER {
        let checked = &assessment.links[&step];
        write!(body, "\n\n{}", step.label()).unwrap();
        if let Some(link) = checked.link {
            let grade = if checked.trace_ready {
                link.strength.label()
            } else {
                "不明・適用保留"
            };
            write!(body, "\n今回への根拠：{grade}").unwrap();
            if !checked.trace_ready && link.strength != Strength::Unknown {
                write!(body, "（入力時の評価：{}）", link.strength.label()).unwrap();
            }
            if checked.show_reasoning && (checked.trace_ready || link.strength != Strength::Direct)
            {
                if let Some(reasoning) = present(&link.reasoning) {
                    write!(body, "\n{reasoning}").unwrap();
                }
            }
            for id in &link.evidence {
                let (source, evidence) = index[id.as_str()];
                write!(
                    body,
                    "\n{}／対象：{}",
                    trace(source, evidence),
                    evidence.measure.label()
                )
                .unwrap();
                if let Some(exp) = experiment(source, evidence) {
                    write!(body, "／今回への適用：{}", fit(&case.current, exp).label()).unwrap();
                }
            }
        } else {
            body.push_str("\n今回への根拠：不明・未登録");
        }
    }
    for (label, prediction, ready) in [
        ("mRNA", &case.report.mrna, assessment.mrna_ready),
        (
            "分化の表現型",
            &case.report.phenotype,
            assessment.phenotype_ready,
        ),
    ] {
        write!(body, "\n\n{label}の予想").unwrap();
        if let Some(prediction) = prediction.as_ref().filter(|_| ready) {
            write!(
                body,
                "\n{}：{}（条件付き）\n{}",
                prediction.outcome,
                prediction.direction.label(),
                prediction.rationale
            )
            .unwrap();
        } else {
            body.push_str("\n保留。必要な根拠・条件は報告書の論点整理を参照。");
            if let Some(prediction) = prediction
                .as_ref()
                .filter(|p| matches!(p.direction, Direction::Uncertain))
            {
                // Record the uncertainty itself while keeping the unready draft
                // reasoning out of the report. Reasons remain in supported links.
                write!(body, "\n{}：方向は不確実。", prediction.outcome).unwrap();
            }
        }
    }
    body
}

fn report(case: &Case, index: &EvidenceIndex<'_>, assessment: &Assessment<'_>) -> String {
    let mut body = format!("報告書 01　{}", case.title);
    for (label, id) in [("試料 ID", &case.sample_id), ("実験ラン ID", &case.run_id)] {
        if let Some(id) = present(id) {
            write!(body, "\n{label}：{id}").unwrap();
        }
    }
    write!(body, "\n\n今回の処置。{}", treatment(&case.current)).unwrap();
    let current_rows = case.current.rows();
    let primary = index
        .values()
        .filter(|(source, evidence)| {
            source.kind == SourceKind::Primary
                && evidence.verified
                && evidence.location.traceable()
                && experiment(source, evidence).is_some()
        })
        .min_by_key(|(source, evidence)| {
            let comparable_model = experiment(source, evidence).is_some_and(|exp| {
                model_comparison(&current_rows, &exp.conditions.rows()) == "モデル条件は一致"
            });
            (
                evidence.measure != Measure::TargetActivity,
                !comparable_model,
            )
        });
    if let Some((source, evidence)) = primary {
        let exp = experiment(source, evidence).unwrap();
        write!(
            body,
            "\n\n先行実験。{} ［{}／{}］の {}（{}）。{}\n{}。測定：{}。",
            source.title,
            source.id,
            evidence.id,
            exp.title,
            evidence.location.display(),
            treatment(&exp.conditions),
            attribution(source),
            evidence.measure.label()
        )
        .unwrap();
        if let Some(summary) = present(&evidence.summary) {
            let first_paragraph = summary.split("\n\n").next().unwrap_or(summary);
            write!(body, "\n確認した内容：{first_paragraph}").unwrap();
        }
        let b = exp.conditions.rows();
        write!(
            body,
            "\n比較。{}。{}。今回への適用は{}。",
            model_comparison(&current_rows, &b),
            drug_comparison(&case.current, &exp.conditions),
            fit(&case.current, exp).label()
        )
        .unwrap();
        let differences = differing_rows(&current_rows, &b)
            .take(3)
            .collect::<Vec<_>>();
        for (a, b) in &differences {
            write!(
                body,
                "\n{}：今回 {} ／ 文献 {}。",
                a.label, a.display, b.display
            )
            .unwrap();
        }
        if !differences.is_empty() {
            body.push_str("\n全項目は 05 の比較を参照。");
        }
        let measured: Vec<_> = source
            .evidence
            .iter()
            .filter(|e| e.verified && e.experiment.as_deref() == Some(exp.id.as_str()))
            .map(|e| format!("{} ［{}］", e.measure.label(), e.id))
            .collect();
        write!(
            body,
            "\nこの先行実験で確認した測定項目は {}。",
            measured.join("、")
        )
        .unwrap();
    } else {
        body.push_str("\n\n比較対象として図または Methods に紐づけられる確認済みの一次研究実験は不足している。");
    }
    body.push_str("\n\n標的活性の測定から転写や mRNA 量の方向を判断するには下流応答と転写の根拠が要る。分化は表現型の測定を別にたどる。");
    for (label, prediction, ready) in [
        ("mRNA", &case.report.mrna, assessment.mrna_ready),
        (
            "分化の表現型",
            &case.report.phenotype,
            assessment.phenotype_ready,
        ),
    ] {
        if let Some(prediction) = prediction.as_ref().filter(|_| ready) {
            write!(
                body,
                "\n{label}：{} は{}（条件付き）。{}",
                prediction.outcome,
                prediction.direction.label(),
                prediction.rationale
            )
            .unwrap();
        } else {
            write!(body, "\n{label}：方向の判断を保留。").unwrap();
        }
    }
    let unresolved: Vec<_> = Step::ORDER
        .iter()
        .filter(|step| !assessment.links[step].trace_ready)
        .map(|step| step.label())
        .collect();
    if !unresolved.is_empty() {
        write!(
            body,
            "\n適用できる根拠が不足する接続は {}。各接続の資料・評価は 06 を参照。",
            unresolved.join("、")
        )
        .unwrap();
    } else {
        body.push_str("\n各接続の資料・評価は 06 を参照。");
    }
    if assessment.gaps.is_empty() {
        body.push_str("\n\n入力上の不足・適用上の注意は検出されなかった。");
    } else {
        body.push_str("\n\n不足情報と適用上の注意");
        let mut by_scope = BTreeMap::<&str, Vec<&Gap>>::new();
        for gap in &assessment.gaps {
            by_scope.entry(&gap.scope).or_default().push(gap);
        }
        for gaps in by_scope.values() {
            body.push('\n');
            let scope = match gaps[0].scope.as_str() {
                "current" => "今回",
                "product" => "製品",
                "report" => "報告書 01",
                other => other,
            };
            write!(
                body,
                "\n［{scope}］{}",
                gaps.iter()
                    .map(|gap| gap_text(gap))
                    .collect::<Vec<_>>()
                    .join("／")
            )
            .unwrap();
        }
    }
    body
}

fn treatment(conditions: &Conditions) -> String {
    let keys = [
        "drug",
        "medium",
        "addition_stage",
        "addition_timing",
        "addition_minute",
        "wash_removal",
        "continued_exposure",
    ];
    conditions
        .rows()
        .into_iter()
        .filter(|row| keys.contains(&row.key))
        .map(|row| format!("{}は{}", row.label, row.display))
        .collect::<Vec<_>>()
        .join("、")
        + "。"
}

fn attribution(source: &Source) -> String {
    let authors = if source.authors.is_empty() {
        "著者未確認".into()
    } else {
        source.authors.join("、")
    };
    let year = source
        .year
        .map_or_else(|| "年未確認".into(), |year| year.to_string());
    let mut display = format!("{authors}（{year}）");
    for (label, value) in [("PMID", &source.pmid), ("DOI", &source.doi)] {
        if let Some(value) = present(value) {
            write!(display, "／{label} {value}").unwrap();
        }
    }
    display
}

fn gap_text(gap: &Gap) -> String {
    let field = match gap.field {
        "label" => "製品ラベル",
        "manufacturer" => "製造元",
        "target" => "標的",
        "label_evidence" | "claims" => "製品表示",
        "background" => "Background",
        "citations" => "Citations",
        "authors" => "著者",
        "year" => "年",
        "url" => "URL",
        "pmid_or_doi" => "PMID または DOI",
        "fit" => "適用評価",
        "methods" => "Methods",
        "results" => "Results／図",
        "evidence" | "verified" => "資料の根拠",
        "experiment" => "文献実験",
        "sources" => "出典",
        "links" => "根拠の連鎖",
        "phenotype" => "表現型",
        "mrna" if gap.code == "prediction_missing" => "mRNA",
        key => {
            if let Some(step) = Step::ORDER.iter().find(|step| step.key() == key) {
                step.label()
            } else {
                Conditions::default()
                    .rows()
                    .into_iter()
                    .find(|row| row.key == key)
                    .map_or(key, |row| row.label)
            }
        }
    };
    let detail = match gap.code {
        "condition_unreported" => "記載なし",
        "label_evidence_unverified" | "evidence_unverified" | "condition_unchecked" => "未確認",
        "link_has_unverified_evidence" => "未確認の資料を含む",
        "experiment_partial" => "今回の条件と一部一致",
        "experiment_mismatched" => "今回の条件と不一致",
        "experiment_fit_unchecked" => "今回への適用を保留",
        "link_unknown" => "評価は不明",
        "link_lacks_applicable_trace" => "今回の条件に適用できる図・Methods の根拠が不足",
        "no_comparable_primary_experiment" | "link_without_comparable_primary" => {
            "比較可能な一次研究の測定が不足"
        }
        "primary_evidence_missing" => "確認済みの一次研究の根拠が不足",
        "claim_evidence_missing" => "確認済みの紐づけが不足",
        _ => "未登録",
    };
    format!("{field}：{detail}")
}
