use fuzukue_proto::{AgentBackend, AgentSelection, ChatSettings, CodexModel, Tier};

use crate::Workspace;
use toryo_core::codex_family::Family;

pub(crate) struct Defaults {
    light: AgentSelection,
    visual: Option<AgentSelection>,
    standard: AgentSelection,
    heavy: AgentSelection,
    catalog_fallback: [Option<Tier>; 3],
}

impl Defaults {
    fn from_catalog(models: &[CodexModel]) -> Option<Self> {
        let latest = |family| models.iter().filter_map(|m| {
            let (kind, version) = Family::parse(&m.slug)?;
            (kind == family).then_some((version,m))
        }).max_by_key(|(version,_)| *version).map(|(_,model)| model);
        let visual = latest(Family::Terra);
        let available = [latest(Family::Luna).or(visual), latest(Family::Sol), latest(Family::Astra)];
        let select = |tier: Tier, effort: &str, order: [usize; 3]| {
            let (source, model) = order.into_iter()
                .find_map(|index| available[index].map(|model| (Tier::ALL[index], model)))?;
            let effort = model.effort_levels.iter().find(|level| *level == effort)
                .cloned().or_else(|| model.default_effort.clone());
            let selection = AgentSelection {
                backend: AgentBackend::Codex,
                model: Some(model.slug.clone()),
                effort,
            };
            Some((selection, (source != tier).then_some(source)))
        };
        let (light, light_fallback) = select(Tier::Light, "low", [0, 1, 2])?;
        let (standard, standard_fallback) = select(Tier::Standard, "medium", [1, 2, 0])?;
        let (heavy, heavy_fallback) = select(Tier::Heavy, "high", [2, 1, 0])?;
        Some(Self {
            light,
            visual: visual.map(|model| AgentSelection {
                backend: AgentBackend::Codex,
                model: Some(model.slug.clone()),
                effort: model.effort_levels.iter().find(|e| e.as_str() == "low").cloned()
                    .or_else(|| model.default_effort.clone()),
            }),
            standard,
            heavy,
            catalog_fallback: [light_fallback, standard_fallback, heavy_fallback],
        })
    }

    pub(crate) fn catalog_fallback(&self, tier: Tier) -> Option<Tier> {
        self.catalog_fallback[match tier { Tier::Light => 0, Tier::Standard => 1, Tier::Heavy => 2 }]
    }

    pub(crate) fn visual(&self) -> AgentSelection {
        self.visual.clone().unwrap_or_else(|| self.light.clone())
    }

    pub(crate) fn worker(&self, tier: Tier) -> AgentSelection {
        match tier {
            Tier::Light => &self.light,
            Tier::Standard => &self.standard,
            Tier::Heavy => &self.heavy,
        }.clone()
    }
}

impl Workspace {
    pub(crate) async fn prepare_codex_defaults(&self) {
        use std::time::{Duration, Instant};
        let mut next = self.codex_probe.lock().await;
        if next.is_some_and(|time| time > Instant::now()) { return; }
        #[cfg(test)]
        if !self.codex_only_fixture.load(std::sync::atomic::Ordering::Relaxed) { return; }
        #[cfg(not(test))]
        let use_codex = tokio::task::spawn_blocking(crate::claude::cli_efforts).await.is_ok_and(|l| l.is_none());
        #[cfg(test)]
        let use_codex = true;
        let defaults = if use_codex { Defaults::from_catalog(&self.codex_models().await) } else { None };
        let ttl = if use_codex && defaults.is_none() { 30 } else { 300 };
        *self.codex_defaults.write().unwrap() = defaults.map(std::sync::Arc::new);
        *next = Some(Instant::now() + Duration::from_secs(ttl));
    }

    pub(crate) fn codex_defaults(&self) -> Option<std::sync::Arc<Defaults>> {
        self.codex_defaults.read().unwrap().clone()
    }

    pub(crate) fn automatic_summary_model(&self, title: bool) -> AgentSelection {
        let settings = self.agent_settings();
        let configured = if title { settings.thread_title.or(settings.summary) } else { settings.summary };
        configured.or_else(|| self.codex_defaults().map(|defaults| defaults.worker(Tier::Light)))
            .unwrap_or_else(AgentSelection::summary_default)
    }

    pub(crate) fn partner_default_selection(&self, session: Option<&str>, mut settings: ChatSettings) -> ChatSettings {
        let Some(defaults) = self.codex_defaults() else { return settings };
        if settings.model.is_none() && settings.effort.is_none()
            && !self.hub.read_threads(|store| store.partner_default_configured
                || session.is_some_and(|id| store.partner_pinned(id)))
        {
            let selection = defaults.worker(Tier::Standard);
            settings.model = selection.model;
            settings.effort = selection.effort;
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_available_tier_is_selected_instead_of_catalog_order() {
        let model = |slug: &str| CodexModel {
            slug: slug.into(), label: slug.into(),
            effort_levels: vec!["low".into(), "medium".into(), "high".into()],
            default_effort: None,
        };
        let defaults = Defaults::from_catalog(&[
            model("unrelated"), model("gpt-6.2-sol"), model("gpt-6-luna"),
        ]).unwrap();
        assert_eq!(defaults.worker(Tier::Standard).model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(defaults.catalog_fallback(Tier::Standard), None);
        assert!(Defaults::from_catalog(&[model("unrelated")]).is_none());
        let heavy = Defaults::from_catalog(&[model("gpt-6-luna")]).unwrap();
        assert_eq!(heavy.catalog_fallback(Tier::Heavy), Some(Tier::Light));
    }

    #[test]
    fn planner_uses_the_requested_tier_and_records_the_catalog_fallback() {
        let project = crate::test_support::TestDir::new();
        let app = Workspace::new(
            project.path().into(), "127.0.0.1:0".into(), project.path().join("state"),
            std::sync::Arc::new(crate::Hub::new()),
        );
        let defaults = Defaults::from_catalog(&[CodexModel {
            slug: "gpt-6-luna".into(), label: "Luna".into(),
            effort_levels: vec!["low".into(), "medium".into()], default_effort: None,
        }]).unwrap();
        *app.codex_defaults.write().unwrap() = Some(std::sync::Arc::new(defaults));
        let primary = AgentSelection::from_model(Some("gpt-6.2-sol".into()), None);
        let decision = crate::tiers::classify_in_english("Check the notes", None, &Default::default());
        let route = crate::tiers::Route::new(&app, "fixture", crate::planner::ROLE, primary, false, decision)
            .with_codex_defaults(&app, true);
        let (decision, model) = route.initial(&app, None);
        assert_eq!(decision.tier, Tier::Standard);
        assert_eq!(model.selection.model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(model.selection.effort.as_deref(), Some("medium"));
        assert!(decision.reason.contains(harness_text!(
            "preferred models unavailable; using light-tier model",
            "優先モデルが利用できないため light ティアのモデルを使用"
        )));
    }

    #[test]
    fn sol_is_standard_and_legacy_models_are_excluded() {
        let model = |slug: &str| CodexModel {
            slug: slug.into(),
            label: slug.into(),
            effort_levels: vec!["high".into(), "medium".into()],
            default_effort: None,
        };
        assert!(Defaults::from_catalog(&[model("gpt-6-sol")]).is_none());
        let all = Defaults::from_catalog(&["gpt-6.2-sol","gpt-6.10-sol","gpt-6.9-sol","gpt-6.1-terra","gpt-6-luna","gpt-6.3-astra"].map(model)).unwrap();
        assert_eq!(all.worker(Tier::Standard).model.as_deref(), Some("gpt-6.10-sol"));
        assert_eq!(all.worker(Tier::Heavy).model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(all.visual().model.as_deref(), Some("gpt-6.1-terra"));
        assert_eq!(all.worker(Tier::Light).model.as_deref(), Some("gpt-6-luna"));
        let defaults = Defaults::from_catalog(&[model("gpt-6.2-sol")]).unwrap();
        assert_eq!(defaults.worker(Tier::Standard).model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(defaults.catalog_fallback(Tier::Standard), None);
        assert_eq!(defaults.catalog_fallback(Tier::Heavy), Some(Tier::Standard));
        let defaults = Defaults::from_catalog(&[model("gpt-6.2-sol"), model("gpt-6.1-terra")]).unwrap();
        assert_eq!(defaults.worker(Tier::Standard).model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(defaults.catalog_fallback(Tier::Standard), None);
    }
}
