use std::collections::BTreeMap;

use serde::Serialize;

use super::model::*;

#[derive(Serialize)]
pub(super) struct Gap {
    pub scope: String,
    pub code: &'static str,
    pub field: &'static str,
}

pub(super) struct CheckedLink<'a> {
    pub link: Option<&'a Link>,
    pub trace_ready: bool,
    pub primary_match: bool,
    pub show_reasoning: bool,
}

pub(super) struct Assessment<'a> {
    pub gaps: Vec<Gap>,
    pub links: BTreeMap<Step, CheckedLink<'a>>,
    pub mrna_ready: bool,
    pub phenotype_ready: bool,
}

pub(super) fn differing_rows<'a>(
    current: &'a [Row],
    reported: &'a [Row],
) -> impl Iterator<Item = (&'a Row, &'a Row)> {
    current
        .iter()
        .zip(reported)
        .filter(|(a, b)| a.comparable && b.comparable && a.display != b.display)
}

pub(super) fn fit(current: &Conditions, experiment: &Experiment) -> Fit {
    if let (Some(drug), Some(paper_drug)) = (
        current.drug.observed(),
        experiment.conditions.drug.observed(),
    ) {
        if drug != paper_drug {
            return Fit::Mismatched;
        }
    }
    let current = current.rows();
    let reported = experiment.conditions.rows();
    if experiment.fit == Fit::Matched {
        if !transfer_basis(&experiment.conditions) {
            return Fit::NotChecked;
        }
        if differing_rows(&current, &reported).next().is_some() {
            return Fit::Mismatched;
        }
        if reported.iter().chain(&current).any(|row| !row.comparable) {
            return Fit::NotChecked;
        }
    }
    if experiment.fit == Fit::Partial && !transfer_basis(&experiment.conditions) {
        return Fit::NotChecked;
    }
    experiment.fit
}

fn transfer_basis(conditions: &Conditions) -> bool {
    [
        &conditions.species,
        &conditions.cell,
        &conditions.cell_model,
        &conditions.drug,
        &conditions.final_concentration,
        &conditions.addition_stage,
    ]
    .into_iter()
    .all(|reading| reading.observed().is_some())
        && (conditions.addition_minute.observed().is_some()
            || conditions.addition_timing.observed().is_some())
        && conditions.continued_exposure.comparable()
        && conditions.wash_removal.comparable()
}

pub(super) fn experiment<'a>(source: &'a Source, evidence: &Evidence) -> Option<&'a Experiment> {
    let id = evidence.experiment.as_deref()?;
    source
        .experiments
        .iter()
        .find(|experiment| experiment.id == id)
}

impl<'a> Assessment<'a> {
    pub fn new(case: &'a Case, index: &EvidenceIndex<'a>) -> Self {
        let mut result = Self {
            gaps: Vec::new(),
            links: BTreeMap::new(),
            mrna_ready: false,
            phenotype_ready: false,
        };
        let product_fields = [
            ("label", &case.product.label),
            ("manufacturer", &case.product.manufacturer),
            ("target", &case.product.target),
        ];
        for (key, _) in product_fields.iter().filter(|(_, value)| value.is_empty()) {
            result.gap("product", "missing_product_field", key);
        }
        let mut verified_label = false;
        for claim in &case.product.claims {
            if !index[claim.label_evidence.as_str()].1.verified {
                result.gap(
                    &claim.label_evidence,
                    "label_evidence_unverified",
                    "label_evidence",
                );
            } else {
                verified_label = true;
            }
            for (role, field) in [
                (Role::Background, "background"),
                (Role::Citation, "citations"),
            ] {
                if !claim.related_evidence.iter().any(|id| {
                    index
                        .get(id.as_str())
                        .is_some_and(|(source, evidence)| source.role == role && evidence.verified)
                }) {
                    result.gap(&claim.label_evidence, "claim_evidence_missing", field);
                }
            }
        }
        if !verified_label {
            result.gap("product", "verified_label_missing", "claims");
        }
        result.conditions("current", &case.current);
        let mut primary = false;
        for source in &case.sources {
            if source.authors.is_empty() {
                result.gap(&source.id, "authors_missing", "authors");
            }
            if source.year.is_none() {
                result.gap(&source.id, "year_missing", "year");
            }
            if present(&source.url).is_none() {
                result.gap(&source.id, "url_missing", "url");
            }
            if source.kind == SourceKind::Primary
                && present(&source.doi).is_none()
                && present(&source.pmid).is_none()
            {
                result.gap(&source.id, "identifier_missing", "pmid_or_doi");
            }
            if source.evidence.is_empty() {
                result.gap(&source.id, "source_has_no_evidence", "evidence");
            }
            if source.kind == SourceKind::Primary
                && source
                    .evidence
                    .iter()
                    .any(|e| e.verified && e.location.traceable())
            {
                primary = true;
            }
            for exp in &source.experiments {
                let scope = format!("{}/{}", source.id, exp.id);
                let code = match fit(&case.current, exp) {
                    Fit::Matched => None,
                    Fit::Partial => Some("experiment_partial"),
                    Fit::Mismatched => Some("experiment_mismatched"),
                    Fit::NotChecked => Some("experiment_fit_unchecked"),
                };
                if let Some(code) = code {
                    result.gap(&scope, code, "fit");
                }
                result.conditions(&scope, &exp.conditions);
            }
            for evidence in &source.evidence {
                if !evidence.verified {
                    result.gap(&evidence.id, "evidence_unverified", "verified");
                }
                if source.kind == SourceKind::Primary {
                    if present(&evidence.location.methods).is_none() {
                        result.gap(&evidence.id, "methods_missing", "methods");
                    }
                    if present(&evidence.location.results).is_none()
                        && present(&evidence.location.figure).is_none()
                    {
                        result.gap(&evidence.id, "results_missing", "results");
                    }
                    if evidence.experiment.is_none() {
                        result.gap(&evidence.id, "experiment_missing", "experiment");
                    }
                }
            }
        }
        if !primary {
            result.gap("report", "primary_evidence_missing", "sources");
        }

        let mut chain_ready = product_fields.iter().all(|(_, value)| !value.is_empty())
            && verified_label
            && transfer_basis(&case.current);
        let mut primary_match = false;
        for step in Step::ORDER {
            let link = case.report.links.iter().find(|link| link.step == step);
            let checked = result.check_link(case, index, step, link);
            chain_ready &= checked.trace_ready;
            primary_match |= checked.primary_match;
            result.links.insert(step, checked);
            if step == Step::Mrna {
                result.mrna_ready = chain_ready && primary_match && case.report.mrna.is_some();
            }
        }
        result.phenotype_ready =
            result.mrna_ready && chain_ready && primary_match && case.report.phenotype.is_some();
        if !primary_match {
            result.gap("report", "no_comparable_primary_experiment", "links");
        }
        if case.report.mrna.is_none() {
            result.gap("report", "prediction_missing", "mrna");
        }
        if case.report.phenotype.is_none() {
            result.gap("report", "prediction_missing", "phenotype");
        }
        result
    }

    fn check_link(
        &mut self,
        case: &Case,
        index: &EvidenceIndex<'_>,
        step: Step,
        link: Option<&'a Link>,
    ) -> CheckedLink<'a> {
        let mut checked = CheckedLink {
            link,
            trace_ready: false,
            primary_match: false,
            show_reasoning: false,
        };
        let Some(link) = link else {
            self.gap("report", "link_missing", step.key());
            return checked;
        };
        let cited: Vec<_> = link.evidence.iter().map(|id| index[id.as_str()]).collect();
        checked.show_reasoning = cited.iter().all(|(_, evidence)| evidence.verified);
        if link.strength == Strength::Unknown {
            self.gap("report", "link_unknown", step.key());
            return checked;
        }
        if !checked.show_reasoning {
            self.gap("report", "link_has_unverified_evidence", step.key());
            return checked;
        }
        let traceable = cited.iter().filter(|(source, evidence)| {
            source.kind != SourceKind::Manufacturer && evidence.location.traceable()
        });
        let usable_fit = |source: &Source, evidence: &Evidence| {
            experiment(source, evidence).map(|experiment| fit(&case.current, experiment))
        };
        let usable_trace = |source: &Source, evidence: &Evidence| {
            matches!(
                usable_fit(source, evidence),
                Some(Fit::Matched | Fit::Partial)
            ) || (link.strength != Strength::Direct && experiment(source, evidence).is_none())
        };
        checked.primary_match = traceable.clone().any(|(source, evidence)| {
            source.kind == SourceKind::Primary
                && evidence.measure == step.measure()
                && experiment(source, evidence).is_some_and(|exp| {
                    case.current.drug.observed().is_some()
                        && case.current.drug.observed() == exp.conditions.drug.observed()
                })
                && matches!(
                    usable_fit(source, evidence),
                    Some(Fit::Matched | Fit::Partial)
                )
        });
        checked.trace_ready = traceable.clone().any(|(source, evidence)| {
            usable_trace(source, evidence)
                && (link.strength != Strength::Direct
                    || (source.kind == SourceKind::Primary
                        && evidence.strength == Strength::Direct
                        && evidence.measure == step.measure()
                        && usable_fit(source, evidence) == Some(Fit::Matched)))
        });
        if !checked.trace_ready {
            self.gap("report", "link_lacks_applicable_trace", step.key());
        } else if !checked.primary_match {
            self.gap("report", "link_without_comparable_primary", step.key());
        }
        checked
    }

    fn conditions(&mut self, scope: &str, conditions: &Conditions) {
        for row in conditions.rows().into_iter().filter(|row| !row.comparable) {
            let code = if row.display == "記載なし" {
                "condition_unreported"
            } else {
                "condition_unchecked"
            };
            self.gap(scope, code, row.key);
        }
    }

    fn gap(&mut self, scope: &str, code: &'static str, field: &'static str) {
        self.gaps.push(Gap {
            scope: scope.into(),
            code,
            field,
        });
    }
}
