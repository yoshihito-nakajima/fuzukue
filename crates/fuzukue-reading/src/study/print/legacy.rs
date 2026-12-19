//! Compatibility with the inhibitor v1 handout. Study IDs are user-chosen.
use super::{escape, lecture_paragraph, Section};
use std::fmt::Write as _;

#[derive(Clone, Copy)]
pub(super) struct Format {
    labels: bool,
    comparison: bool,
    generated: bool,
}

impl Format {
    pub(super) fn for_section(section: &Section) -> Self {
        let generated = section.source.location == "05_実験条件の比較/README.md";
        let labels = (section.id.starts_with("evidence-")
            && section.lecture.contains("資料 ID：")
            && section.lecture.contains("評価対象："))
            || (section.id.starts_with("stage-")
                && section.source.rights
                    == "入力者による実験記録・要約・論点整理。個別資料は根拠資料の節を参照。");
        Self {
            labels,
            comparison: section.id == "stage-05",
            generated,
        }
    }

    pub(super) fn emphasize(self, label: &str) -> bool {
        self.labels
            && matches!(
                label,
                "実験目的" | "研究目的" | "評価対象" | "実験" | "資料 ID" | "補足" | "パネル"
            )
    }

    // Inhibitor v1 writes one experiment per paragraph. Only use the table for
    // its recognized row syntax, retaining unrecognized paragraphs as text.
    pub(super) fn comparison(self, html: &mut String, text: &str) -> bool {
        if !self.comparison {
            return false;
        }
        let lines: Vec<_> = text.lines().collect();
        let Some(first) = lines.iter().position(|line| comparison_row(line).is_some()) else {
            return false;
        };
        let Some(rows) = lines[first..]
            .iter()
            .map(|line| comparison_row(line))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        // For excerpts without the generated locator require the experiment
        // heading, assessment and final timing row as well as the row grammar.
        if !self.generated
            && !(first >= 2
                && lines[0].rsplit_once(" ［").is_some_and(|(_, ids)| {
                    ids.strip_suffix('］').is_some_and(|ids| ids.contains('／'))
                })
                && lines[1].contains("適用評価：")
                && rows.len() >= 2
                && rows.last().is_some_and(|row| row[0] == "刺激との前後関係"))
        {
            return false;
        }
        if first > 0 {
            writeln!(html, "<h3 class=\"experiment\">{}</h3>", escape(lines[0])).unwrap();
            if first > 1 {
                lecture_paragraph(html, &lines[1..first].join("\n"), self);
            }
        }
        html.push_str(concat!(
            "<table class=\"comparison\"><thead><tr><th scope=\"col\">項目</th>",
            "<th scope=\"col\">今回</th><th scope=\"col\">文献</th>",
            "<th scope=\"col\">比較</th></tr></thead><tbody>\n",
        ));
        for [label, current, reference, relation] in rows {
            writeln!(
                html,
                "<tr><th scope=\"row\">{}</th><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(label),
                escape(current),
                escape(reference),
                escape(relation)
            )
            .unwrap();
        }
        html.push_str("</tbody></table>\n");
        true
    }
}

fn comparison_row(line: &str) -> Option<[&str; 4]> {
    let (label, values) = line.split_once("：今回 ")?;
    let (current, reference) = values.split_once(" ／ 文献 ")?;
    if reference.contains(" ／ 文献 ") {
        return None;
    }
    if label == "刺激との前後関係" {
        return Some([label, current, reference, ""]);
    }
    let (reference, relation) = reference.strip_suffix('］')?.rsplit_once(" ［")?;
    matches!(relation, "共通" | "差あり" | "比較保留")
        .then_some([label, current, reference, relation])
}
