use anyhow::Result;
use fuzukue_server_protocol::{
    AutoModelDecision, AutoModelReason, ConversationBackend, ConversationModelOption, ConversationModelSelection,
    ModelRole,
};
use toryo_core::AgentAdapter;

use crate::{service::Server, settings::Toryo};

pub(crate) fn backend(adapter: Option<AgentAdapter>) -> ConversationBackend {
    if adapter == Some(AgentAdapter::Claude) {
        ConversationBackend::Claude
    } else {
        ConversationBackend::Codex
    }
}

pub(crate) fn adapter(backend: Option<ConversationBackend>) -> AgentAdapter {
    match backend {
        Some(ConversationBackend::Claude) => AgentAdapter::Claude,
        _ => AgentAdapter::Codex,
    }
}

pub(crate) fn configured_worker_model(route: &Toryo) -> ConversationModelSelection {
    ConversationModelSelection {
        fast: false,
        automatic: false,
        backend: Some(backend(route.project_adapter)),
        model: route.project_model.clone(),
        effort: route.project_effort.clone(),
    }
}

impl Server {
    pub(crate) fn default_role_model(&self, role: ModelRole) -> Result<ConversationModelSelection> {
        Ok(self
            .store
            .role_model(None, role)?
            .unwrap_or_else(|| self.initial_role_model(role)))
    }

    fn initial_role_model(&self, role: ModelRole) -> ConversationModelSelection {
        let front = || ConversationModelSelection {
            fast: false,
            automatic: false,
            backend: Some(backend(self.settings.desk.adapter)),
            model: self.settings.models.front.clone(),
            effort: self.settings.models.front_effort.clone(),
        };
        match role {
            ModelRole::Front => front(),
            ModelRole::Consult => ConversationModelSelection {
                fast: false,
                automatic: false,
                backend: Some(backend(self.settings.desk.adapter)),
                model: self.settings.consult_model().to_owned(),
                effort: None,
            },
            ModelRole::Light | ModelRole::Heavy | ModelRole::Bulk => self
                .settings
                .workspace(None)
                .as_ref()
                .map(configured_worker_model)
                .unwrap_or_else(|_| front()),
        }
    }

    pub(crate) fn role_override(
        &self,
        thread: &str,
        role: ModelRole,
    ) -> Result<Option<ConversationModelSelection>> {
        Ok(self.store.role_model(Some(thread), role)?.map(|mut choice| {
            // Older front-desk choices belonged to the configured desk backend.
            // Preserve that pairing when the editable global default changes.
            if choice.backend.is_none() {
                let legacy_default = self.initial_role_model(ModelRole::Front);
                choice.backend = legacy_default.backend;
                choice.effort = legacy_default.effort;
            }
            choice
        }))
    }

    pub(crate) fn resolve_role_model(&self, thread: &str, role: ModelRole) -> Result<ConversationModelSelection> {
        match self.role_override(thread, role)? {
            Some(choice) => Ok(choice),
            None => self.default_role_model(role),
        }
    }
}

// Classify locally so choosing the first model never costs another model turn.
fn workload(role: ModelRole, text: &str) -> AutoModelReason {
    use AutoModelReason::*;
    let text = text.trim();
    if text.is_empty() {
        return Standard;
    }
    if role == ModelRole::Heavy || (role != ModelRole::Bulk && text.chars().nth(1200).is_some()) {
        return Complex;
    }
    let lower = text.to_ascii_lowercase();
    if [
        "設計",
        "実装",
        "レビュー",
        "仕様",
        "矛盾",
        "検証",
        "調査",
        "調べ",
        "原因",
        "解析",
        "修正",
        "変更",
        "更新",
        "削除",
        "移行",
        "最適化",
        "セキュリティ",
        "デプロイ",
        "慎重",
        "じっくり",
        "review",
        "implement",
        "debug",
        "analy",
        "design",
        "investigat",
        "migrat",
        "security",
        "refactor",
        "deploy",
        "optimiz",
        "diagnos",
        "verify",
        "fix ",
    ]
    .iter()
    .any(|keyword| lower.contains(keyword))
    {
        return Complex;
    }
    let short = text.chars().nth(160).is_none();
    if matches!(role, ModelRole::Bulk | ModelRole::Light)
        || (short
            && [
                "短く",
                "言い換",
                "書き換え",
                "要約",
                "翻訳",
                "訳して",
                "一言",
                "教えて",
                "とは",
                "って何",
                "意味",
                "何時",
                "何日",
                "何曜日",
                "ありがとう",
                "おはよう",
                "こんにちは",
                "？",
                "?",
                "shorten",
                "rephrase",
                "summarize",
                "translate",
                "hello",
                "thanks",
            ]
            .iter()
            .any(|keyword| lower.contains(keyword)))
    {
        Quick
    } else {
        Standard
    }
}

// Provider descriptions stay on the server. They are useful for matching
// tasks to a capability, but are not instructions for the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub option: ConversationModelOption,
    kind: AutoModelReason,
    older: bool,
    images: Option<bool>,
}

impl Candidate {
    pub(crate) fn from_cli(option: ConversationModelOption, row: &serde_json::Value) -> Self {
        use AutoModelReason::*;
        let info = format!(
            "{} {} {}",
            row["description"].as_str().unwrap_or_default(),
            option.label,
            option.model
        )
        .to_ascii_lowercase();
        let has = |keywords: &[&str]| keywords.iter().any(|word| info.contains(word));
        let kind = if has(&["complex", "most capable", "advanced reasoning", "heavy", "opus"]) {
            Complex
        } else if has(&["everyday", "general purpose", "balanced", "sonnet"]) {
            Standard
        } else if has(&["fast", "light", "mini", "haiku", "affordable", "simpler", "easier"]) {
            Quick
        } else {
            Standard
        };
        let images = row["inputModalities"]
            .as_array()
            .map(|modes| modes.iter().any(|mode| mode == "image"));
        Self {
            option,
            kind,
            older: has(&["previous generation", "legacy", "deprecated"]),
            images,
        }
    }
}

// The router only sees a service, its live catalog and the current request.
// There is deliberately no fixed model, saved effort or role preference here.
fn decide(
    backend: ConversationBackend,
    reason: AutoModelReason,
    models: &[Candidate],
    requested: Option<(&str, Option<&str>)>,
    image: bool,
    fast: bool,
) -> Result<AutoModelDecision> {
    use AutoModelReason::*;
    let candidates = models.iter().filter(|c| {
        c.option.backend == backend && (!fast || c.option.supports_fast) && (!image || c.images != Some(false))
    });
    let selection = |model: &str, effort: Option<&str>, reason| AutoModelDecision {
        selection: ConversationModelSelection {
            fast,
            automatic: false,
            backend: Some(backend),
            model: model.to_owned(),
            effort: effort.map(str::to_owned),
        },
        reason,
    };
    if let Some((model, effort)) = requested {
        if candidates
            .clone()
            .any(|c| c.option.model == model && effort.is_none_or(|e| c.option.efforts.iter().any(|v| v == e)))
        {
            return Ok(selection(model, effort, Delegated));
        }
    }
    let desired = match reason {
        Quick => "low",
        Complex => "high",
        _ => "medium",
    };
    // Resolve ties in catalog order without interpreting a provider's default
    // flag as a preference. Prefer explicit capabilities to opaque aliases.
    let chosen = candidates.rev().max_by_key(|c| (
        c.option.model != "default",
        !image || c.images == Some(true),
        !c.older,
        c.kind == reason,
        c.option.efforts.iter().any(|e| e == desired),
        c.kind == Standard,
    )).ok_or_else(|| anyhow::anyhow!(
        "No compatible {}{} models available for automatic selection. Check the model list or choose a model.",
        backend.as_str(), if fast { " Fast" } else { "" }))?;
    let effort = chosen
        .option
        .efforts
        .iter()
        .find(|e| e.as_str() == desired)
        .map(String::as_str);
    Ok(selection(&chosen.option.model, effort, reason))
}

impl Server {
    pub(crate) fn worker_model_options(&self, thread: &str) -> Result<serde_json::Value> {
        let mut options = serde_json::Map::new();
        for role in [ModelRole::Light, ModelRole::Heavy, ModelRole::Bulk] {
            let choice = self.resolve_role_model(thread, role)?;
            if let Some(backend) = choice.backend.filter(|_| choice.automatic) {
                let candidates: serde_json::Map<_, _> = self
                    .desk
                    .auto_catalog(&self.home, backend)
                    .into_iter()
                    .filter(|entry| !choice.fast || entry.option.supports_fast)
                    .map(|entry| (entry.option.model, serde_json::json!(entry.option.efforts)))
                    .collect();
                if !candidates.is_empty() {
                    options.insert(role.as_str().to_owned(), candidates.into());
                }
            }
        }
        Ok(options.into())
    }

    pub(crate) async fn select_model(
        &self,
        thread: Option<&str>,
        role: ModelRole,
        text: &str,
        requested: Option<(&str, Option<&str>)>,
        image: bool,
    ) -> Result<ConversationModelSelection> {
        let setting = match thread {
            Some(id) => self.resolve_role_model(id, role)?,
            None => self.default_role_model(role)?,
        };
        if !setting.automatic {
            return Ok(setting);
        }
        let backend = setting
            .backend
            .ok_or_else(|| anyhow::anyhow!("Choose a service for automatic selection"))?;
        let catalog = self.desk.routing_catalog(&self.home, backend).await?;
        let decision = decide(backend, workload(role, text), &catalog, requested, image, setting.fast)?;
        if let Some(id) = thread {
            self.store.save_auto_model(id, role, &decision)?;
        }
        Ok(decision.selection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(model: &str, description: &str) -> Candidate {
        Candidate::from_cli(
            ConversationModelOption {
                supports_fast: false,
                backend: ConversationBackend::Codex,
                model: model.into(),
                label: model.into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
            },
            &serde_json::json!({"description":description}),
        )
    }

    #[test]
    fn quick_intent_never_overrides_complex_context() {
        use AutoModelReason::*;
        for (text, expected) in [
            ("この一文を短くして", Quick),
            ("Translate this into English", Quick),
            ("仕様の矛盾を短くまとめて？", Complex),
            ("Review this code?", Complex),
            ("そのまま進めて", Standard),
            ("", Standard),
        ] {
            assert_eq!(workload(ModelRole::Front, text), expected);
        }
        assert_eq!(workload(ModelRole::Heavy, "shorten this"), Complex);
        assert_eq!(workload(ModelRole::Bulk, "translate texts"), Quick);
    }

    #[test]
    fn automatic_selection_uses_task_fit_not_the_default_or_a_saved_role() -> Result<()> {
        use AutoModelReason::*;
        let models = [
            candidate("a", "Most capable model"),
            candidate("b", "Fast and affordable for easier tasks"),
            candidate("c", "Everyday coding"),
            candidate("d", "Legacy fast model"),
        ];
        for (role, text, name, effort) in [
            (ModelRole::Front, "短くして", "b", "low"),
            (ModelRole::Front, "次の段落を続けて", "c", "medium"),
            (ModelRole::Consult, "仕様をレビュー", "a", "high"),
            (ModelRole::Light, "translate this", "b", "low"),
            (ModelRole::Heavy, "extend this", "a", "high"),
            (ModelRole::Bulk, "edit titles", "b", "low"),
        ] {
            let result = decide(
                ConversationBackend::Codex,
                workload(role, text),
                &models,
                None,
                false,
                false,
            )?;
            assert_eq!(result.selection.model, name);
            assert_eq!(result.selection.effort.as_deref(), Some(effort));
            assert!(!result.selection.automatic);
        }
        let pick = |request| decide(ConversationBackend::Codex, Quick, &models, request, false, false);
        assert_eq!(pick(Some(("a", Some("medium"))))?.reason, Delegated);
        assert_eq!(pick(Some(("a", Some("unknown"))))?, pick(None)?);
        assert_eq!(pick(Some(("unavailable", None)))?, pick(None)?);
        Ok(())
    }

    #[test]
    fn no_automatic_route_to_a_missing_unsupported_or_cross_service_model() -> Result<()> {
        use AutoModelReason::*;
        use ConversationBackend::*;
        let mut text = candidate("a", "everyday");
        text.images = Some(false);
        let mut visual = candidate("b", "visual");
        visual.images = Some(true);
        visual.option.efforts.clear();
        let mut other = candidate("c", "everyday");
        other.option.backend = Claude;
        let models = [text, visual, other];
        assert!(decide(Codex, Standard, &[], None, false, false).is_err());
        assert!(decide(Codex, Quick, &models[2..], None, false, false).is_err());
        assert!(decide(Codex, Standard, &models[..1], None, true, false).is_err());
        let image = decide(Codex, Standard, &models, Some(("a", None)), true, false)?;
        assert_eq!(image.selection.model, "b");
        assert_eq!(image.selection.effort, None);
        assert_eq!(image.reason, Standard);
        let text = decide(Codex, Standard, &models, Some(("c", None)), false, false)?;
        assert_eq!(text.selection.model, "a");
        assert_eq!(text.reason, Standard);
        Ok(())
    }

    #[test]
    fn fast_limits_all_roles_and_worker_suggestions_without_changing_effort() -> Result<()> {
        use ConversationBackend::Codex;
        let plain = candidate("quick", "fast, affordable");
        let mut eligible = candidate("eligible", "everyday");
        eligible.option.supports_fast = true;
        let models = [plain, eligible];
        for role in ModelRole::ALL {
            let reason = workload(role, "translate");
            let picked = decide(Codex, reason, &models, Some(("quick", None)), false, true)?;
            assert!(picked.selection.fast);
            assert_eq!(picked.selection.model, "eligible");
            assert_eq!(picked.reason, reason);
            let regular = decide(Codex, reason, &models, Some(("quick", None)), false, false)?;
            assert!(!regular.selection.fast);
            assert_eq!(regular.selection.model, "quick");
            let delegated = decide(Codex, reason, &models, Some(("eligible", Some("high"))), false, true)?;
            assert_eq!(delegated.reason, AutoModelReason::Delegated);
            assert_eq!(delegated.selection.effort.as_deref(), Some("high"));
            assert!(delegated.selection.fast);
            assert!(decide(Codex, reason, &models[..1], None, false, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn prior_settings_are_fixed_and_never_serialize_an_automatic_flag() {
        let prior = serde_json::json!({"backend":"codex","model":"base","effort":"high"});
        let old: ConversationModelSelection = serde_json::from_value(prior.clone()).unwrap();
        assert!(!old.automatic && !old.fast);
        assert_eq!(serde_json::to_value(old).unwrap(), prior);
    }
}
