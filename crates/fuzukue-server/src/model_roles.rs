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
            automatic: false,
            backend: Some(backend(self.settings.desk.adapter)),
            model: self.settings.models.front.clone(),
            effort: self.settings.models.front_effort.clone(),
        };
        match role {
            ModelRole::Front => front(),
            ModelRole::Consult => ConversationModelSelection {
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

// A first-pass decision must not require another model turn. Ambiguous follow-ups,
// attachments and tool notifications keep the baseline rather than guessing.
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

fn decide(
    mut baseline: ConversationModelSelection,
    preferred: Option<&ConversationModelSelection>,
    reason: AutoModelReason,
    models: &[ConversationModelOption],
    requested: Option<(&str, Option<&str>)>,
) -> AutoModelDecision {
    use AutoModelReason::*;
    baseline.automatic = false;
    let find = |id: &str| {
        models
            .iter()
            .find(|m| m.model == id && Some(m.backend) == baseline.backend)
    };
    if let Some((model, effort)) = requested {
        if let Some(candidate) = find(model) {
            if effort.is_none_or(|e| candidate.efforts.iter().any(|v| v == e)) {
                return AutoModelDecision {
                    selection: ConversationModelSelection {
                        automatic: false,
                        backend: baseline.backend,
                        model: model.to_owned(),
                        effort: effort.map(str::to_owned),
                    },
                    reason: Delegated,
                };
            }
        }
    }
    let desired = match reason {
        Quick => "low",
        Complex => "high",
        _ => {
            return AutoModelDecision {
                selection: baseline,
                reason: Standard,
            };
        }
    };
    let candidate = preferred.filter(|p| p.backend == baseline.backend).unwrap_or(&baseline);
    if let Some(available) = find(&candidate.model) {
        let mut selection = candidate.clone();
        selection.automatic = false;
        let keep = reason == Complex
            && matches!(
                candidate.effort.as_deref(),
                Some("xhigh" | "max" | "ultra" | "persistent")
            );
        if !keep && available.efforts.iter().any(|e| e == desired) {
            selection.effort = Some(desired.to_owned());
        }
        if selection.effort.as_ref().is_none_or(|e| available.efforts.contains(e)) {
            return AutoModelDecision { selection, reason };
        }
    }
    AutoModelDecision {
        selection: baseline,
        reason: Fallback,
    }
}

impl Server {
    // A role can lend its model to another role without changing either setting.
    // A backend boundary is also a data boundary, even in automatic mode.
    fn allowed_models(&self, thread: &str, backend: ConversationBackend) -> Result<Vec<ConversationModelOption>> {
        let mut catalog = self.desk.auto_catalog(&self.home, backend);
        let mut allowed = Vec::new();
        for role in ModelRole::ALL {
            let choice = self.resolve_role_model(thread, role)?;
            if choice.backend == Some(backend) {
                allowed.push(choice.model);
            }
        }
        catalog.retain(|item| item.backend == backend && allowed.contains(&item.model));
        Ok(catalog)
    }

    pub(crate) fn worker_model_options(&self, thread: &str) -> Result<serde_json::Value> {
        let mut options = serde_json::Map::new();
        for role in [ModelRole::Light, ModelRole::Heavy, ModelRole::Bulk] {
            let choice = self.resolve_role_model(thread, role)?;
            if let Some(backend) = choice.backend.filter(|_| choice.automatic) {
                let candidates: serde_json::Map<_, _> = self
                    .allowed_models(thread, backend)?
                    .into_iter()
                    .map(|item| (item.model, serde_json::json!(item.efforts)))
                    .collect();
                if !candidates.is_empty() {
                    options.insert(role.as_str().to_owned(), candidates.into());
                }
            }
        }
        Ok(options.into())
    }

    pub(crate) fn select_model(
        &self,
        thread: &str,
        role: ModelRole,
        text: &str,
        requested: Option<(&str, Option<&str>)>,
    ) -> Result<ConversationModelSelection> {
        let baseline = self.resolve_role_model(thread, role)?;
        if !baseline.automatic {
            return Ok(baseline);
        }
        let reason = workload(role, text);
        let preferred = match reason {
            AutoModelReason::Quick if role != ModelRole::Bulk => Some(ModelRole::Light),
            AutoModelReason::Complex => Some(ModelRole::Heavy),
            _ => None,
        };
        let preferred = preferred
            .filter(|r| *r != role)
            .map(|r| self.resolve_role_model(thread, r))
            .transpose()?;
        let catalog = match baseline.backend {
            Some(backend) if requested.is_some() => self.allowed_models(thread, backend)?,
            Some(backend) if reason != AutoModelReason::Standard => self.desk.auto_catalog(&self.home, backend),
            _ => Vec::new(),
        };
        let decision = decide(baseline, preferred.as_ref(), reason, &catalog, requested);
        self.store.save_auto_model(thread, role, &decision)?;
        Ok(decision.selection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(name: &str) -> ConversationModelSelection {
        ConversationModelSelection {
            automatic: true,
            backend: Some(ConversationBackend::Codex),
            model: name.into(),
            effort: Some("high".into()),
        }
    }

    fn option(name: &str) -> ConversationModelOption {
        ConversationModelOption {
            backend: ConversationBackend::Codex,
            model: name.into(),
            label: name.into(),
            efforts: vec!["low".into(), "high".into()],
        }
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
    fn automatic_routing_only_uses_supported_combinations_on_the_same_backend() {
        use AutoModelReason::*;
        let base = choice("base");
        let mut light = choice("light");
        let catalog = [option("base"), option("light")];
        let pick = |target: &ConversationModelSelection, models: &[ConversationModelOption], requested| {
            decide(base.clone(), Some(target), Quick, models, requested)
        };
        let quick = pick(&light, &catalog, None);
        assert_eq!(quick.selection.model, "light");
        assert_eq!(quick.selection.effort.as_deref(), Some("low"));
        assert!(!quick.selection.automatic);
        assert_eq!(pick(&light, &[], None).reason, Fallback);
        let forced = pick(&light, &catalog, Some(("base", Some("low"))));
        assert_eq!(forced.reason, Delegated);
        assert_eq!(forced.selection.model, "base");
        assert_eq!(pick(&light, &catalog, Some(("base", Some("unknown")))), quick);
        assert_eq!(pick(&light, &catalog, Some(("outside", None))), quick);
        light.backend = Some(ConversationBackend::Claude);
        let same = pick(&light, &catalog, None);
        assert_eq!(same.selection.backend, base.backend);
        assert_eq!(same.selection.model, base.model);
        assert_eq!(base.effort.as_deref(), Some("high"));
    }

    #[test]
    fn prior_settings_are_fixed_and_never_serialize_an_automatic_flag() {
        let prior = serde_json::json!({"backend":"codex","model":"base","effort":"high"});
        let old: ConversationModelSelection = serde_json::from_value(prior.clone()).unwrap();
        assert!(!old.automatic);
        assert_eq!(serde_json::to_value(old).unwrap(), prior);
    }
}
