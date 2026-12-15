use super::{
    decide, speed, workload, AutoModelDecision, AutoModelReason, Candidate, ConversationBackend,
    ConversationModelSelection, ModelRequest, ModelRole,
};
use anyhow::{ensure, Context, Result};

// Filter the desk's choices and the dispatcher's choices in the same place.
// Never apply this filter to the manual model picker or to its cached catalog.
pub(super) enum AutomaticCatalog {
    Astra(Candidate),
    Other(ConversationBackend, Vec<Candidate>),
}

fn gpt_family(model: &str) -> Option<((u32, u32), &str)> {
    let (version, family) = model.strip_prefix("gpt-")?.split_once('-')?;
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some(((major.parse().ok()?, minor.parse().ok()?), family))
}

// A partial catalog may omit both the latest entry and legacy annotations.
const MIN_ASTRA_VERSION: (u32, u32) = (6, 3);
const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];

fn allowed_efforts(role: ModelRole) -> &'static [&'static str] {
    match role {
        ModelRole::Light | ModelRole::Bulk => &EFFORTS[..=2],
        ModelRole::Front => &EFFORTS[1..],
        ModelRole::Heavy | ModelRole::Consult => &EFFORTS[2..],
    }
}

impl AutomaticCatalog {
    pub(super) fn new(backend: ConversationBackend, role: ModelRole, mut models: Vec<Candidate>) -> Result<Self> {
        models.retain(|c| c.option.backend == backend);
        if backend != ConversationBackend::Codex {
            return Ok(Self::Other(backend, models));
        }
        // Select the generation before checking Fast, images or desk suggestions.
        // A missing capability must never silently select an older generation.
        let mut recognized = false;
        let mut newest = None;
        for (i, candidate) in models.iter().enumerate() {
            let name = &candidate.option.model;
            if name == "gpt-reserve" {
                recognized = true;
            }
            let Some((version, family)) = gpt_family(name) else {
                continue;
            };
            let base = family.split_once('-').map_or(family, |(base, _)| base);
            recognized |= matches!(base, "astra" | "sol" | "terra" | "luna" | "mini");
            if family == "astra"
                && version >= MIN_ASTRA_VERSION
                && !candidate.older
                && newest.is_none_or(|(best, _)| version > best)
            {
                newest = Some((version, i));
            }
        }
        if !recognized {
            return Ok(Self::Other(backend, models));
        }
        let (_, index) = newest.context(
            "No current Astra (GPT-6.3-Astra or newer) in the Codex model list. Refresh the list or choose a fixed model.",
        )?;
        let mut astra = models.swap_remove(index);
        let allowed = allowed_efforts(role);
        astra.option.efforts.retain(|level| allowed.contains(&level.as_str()));
        ensure!(
            !astra.option.efforts.is_empty(),
            "{} offers no supported reasoning effort for the {} role. Check the Codex model list or choose a fixed model.",
            astra.option.model,
            role.as_str()
        );
        Ok(Self::Astra(astra))
    }

    pub(super) fn candidates(&self) -> &[Candidate] {
        match self {
            Self::Astra(model) => std::slice::from_ref(model),
            Self::Other(_, models) => models,
        }
    }

    pub(super) fn choose(
        &self,
        setting: &ConversationModelSelection,
        role: ModelRole,
        text: &str,
        request: ModelRequest<'_>,
    ) -> Result<AutoModelDecision> {
        let task = workload(role, text);
        let model = match self {
            Self::Astra(model) => model,
            Self::Other(backend, models) => {
                let (fast, fast_reason) = speed(setting, request, models);
                let mut decision = decide(*backend, task, models, request.requested, request.image, fast)?;
                decision.fast_reason = fast_reason;
                return Ok(decision);
            }
        };
        let option = &model.option;
        ensure!(
            !request.image || model.images != Some(false),
            "{} cannot accept images",
            option.model
        );
        let (fast, fast_reason) = speed(
            setting,
            ModelRequest {
                requested: None,
                ..request
            },
            self.candidates(),
        );
        ensure!(
            !fast || option.supports_fast,
            "{} does not support Fast. Turn off Fast or choose a fixed model.",
            option.model
        );

        // The model, reasoning effort and Fast suggestions are independent.
        // A stale model name can still carry a useful, compatible effort.
        let suggested = request
            .suggested_effort
            .or_else(|| request.requested.and_then(|(_, level)| level));
        let compatible = suggested.filter(|level| option.efforts.iter().any(|v| v == level));
        let deep = compatible.is_none() && task != AutoModelReason::Quick && needs_deep_reasoning(text);
        let reason = if (request.requested.is_some() || compatible.is_some())
            && request.requested.is_none_or(|(name, _)| name == option.model)
            && suggested == compatible
        {
            AutoModelReason::Delegated
        } else if deep {
            AutoModelReason::Complex
        } else {
            task
        };
        let desired = match (deep, task) {
            (true, _) => "ultra",
            (_, AutoModelReason::Complex) => "high",
            (_, AutoModelReason::Quick) => "low",
            _ => "medium",
        };
        let rank = |level: &str| EFFORTS.iter().position(|&v| v == level).expect("validated effort");
        let effort = compatible
            .or_else(|| {
                let target = rank(desired);
                option
                    .efforts
                    .iter()
                    .min_by_key(|level| rank(level).abs_diff(target))
                    .map(String::as_str)
            })
            .context("No supported reasoning effort for the selected Astra")?;
        Ok(AutoModelDecision {
            selection: ConversationModelSelection {
                backend: Some(option.backend),
                model: option.model.clone(),
                automatic: false,
                effort: Some(effort.to_owned()),
                fast,
                auto_fast: false,
            },
            reason,
            fast_reason,
        })
    }
}

// Do not spend Ultra on every Heavy job, routine change or long document.
fn needs_deep_reasoning(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let has = |keywords: &[&str]| keywords.iter().any(|keyword| lower.contains(keyword));
    has(&[
        "根本原因",
        "デッドロック",
        "競合状態",
        "セキュリティ監査",
        "脅威分析",
        "深く考",
        "徹底的に検証",
        "root cause",
        "deadlock",
        "race condition",
        "security audit",
        "threat model",
        "deep reasoning",
    ]) || (has(&["設計", "design", "architecture"])
        && has(&["実装", "implement", "refactor"])
        && has(&["検証", "テスト", "verify", "test"]))
}
