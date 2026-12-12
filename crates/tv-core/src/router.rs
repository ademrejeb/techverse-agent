use crate::error::{TvError, TvResult};
use crate::models::{ModelProfile, RouteDecision, RoutingStrategy, TaskKind};

#[derive(Debug, Clone)]
pub struct Router {
    pub models: Vec<ModelProfile>,
    pub strategy: RoutingStrategy,
}

impl Router {
    pub fn new(models: Vec<ModelProfile>, strategy: RoutingStrategy) -> Self {
        Self { models, strategy }
    }

    pub fn choose(
        &self,
        task: TaskKind,
        context_tokens: u32,
        requires_tools: bool,
        requires_structured: bool,
        budget_usd: Option<f64>,
    ) -> TvResult<RouteDecision> {
        let mut candidates: Vec<(f64, &ModelProfile)> = self
            .models
            .iter()
            .filter(|model| model.context_window >= context_tokens)
            .filter(|model| !requires_tools || model.capabilities.tools)
            .filter(|model| !requires_structured || model.capabilities.structured_output)
            .filter(|model| {
                budget_usd.is_none_or(|budget| {
                    model
                        .estimated_cost(&crate::models::Usage {
                            input_tokens: context_tokens,
                            output_tokens: model.max_output_tokens.min(2048),
                            cost_usd: None,
                        })
                        .is_none_or(|cost| cost <= budget)
                })
            })
            .map(|model| (self.score(model, task), model))
            .collect();
        if candidates.is_empty() {
            return Err(TvError::Provider(
                "no configured model satisfies the task capability/context/budget requirements"
                    .into(),
            ));
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (score, model) = candidates[0];
        let fallback = candidates
            .iter()
            .skip(1)
            .take(3)
            .map(|(_, candidate)| candidate.key())
            .collect();
        Ok(RouteDecision {
            model: model.clone(),
            task,
            strategy: self.strategy,
            score,
            reason: self.reason(model, task),
            fallback,
        })
    }

    pub fn escalate(&self, current: &str) -> Option<&ModelProfile> {
        let current_quality = self
            .models
            .iter()
            .find(|model| model.key() == current)
            .map(|model| self.quality(model))?;
        self.models
            .iter()
            .filter(|model| self.quality(model) > current_quality)
            .min_by(|a, b| self.quality(a).total_cmp(&self.quality(b)))
    }

    fn score(&self, model: &ModelProfile, task: TaskKind) -> f64 {
        let quality = self.quality(model);
        let cost = model
            .estimated_cost(&crate::models::Usage {
                input_tokens: 10_000,
                output_tokens: 2_000,
                cost_usd: None,
            })
            .unwrap_or(0.0);
        let latency = model.latency_ms.unwrap_or(1500) as f64;
        let task_bonus = match task {
            TaskKind::Architecture | TaskKind::ComplexReasoning => quality * 2.0,
            TaskKind::SimpleEdit | TaskKind::Exploration => 1.0 / (1.0 + cost * 100.0),
            TaskKind::Security => quality * 1.5,
            _ => quality,
        };
        match self.strategy {
            RoutingStrategy::CheapestCapable => -cost * 1000.0 + task_bonus * 0.1,
            RoutingStrategy::FastestCapable => -latency / 1000.0 + task_bonus * 0.1,
            RoutingStrategy::HighestQuality => quality + task_bonus,
            RoutingStrategy::LocalFirst | RoutingStrategy::PrivacyFirst => {
                if model.local {
                    quality + 10.0
                } else {
                    quality - 5.0
                }
            }
            RoutingStrategy::CloudFirst => {
                if model.local {
                    quality - 2.0
                } else {
                    quality + 1.0
                }
            }
            RoutingStrategy::Balanced => quality - cost * 100.0 - latency / 10_000.0,
            RoutingStrategy::Custom => quality,
        }
    }

    fn quality(&self, model: &ModelProfile) -> f64 {
        let mut score = 0.0;
        score += if model.context_window >= 200_000 {
            4.0
        } else if model.context_window >= 100_000 {
            3.0
        } else if model.context_window >= 32_000 {
            2.0
        } else {
            1.0
        };
        score += if model.capabilities.tools { 2.0 } else { 0.0 };
        score += if model.capabilities.structured_output {
            1.0
        } else {
            0.0
        };
        score += model.reliability.unwrap_or(0.7) * 3.0;
        score
    }

    fn reason(&self, model: &ModelProfile, task: TaskKind) -> String {
        format!(
            "{} strategy selected {}/{} for {}: {}k context, tools={}, local={}, estimated input cost={:?}",
            format!("{:?}", self.strategy).to_lowercase(),
            model.provider,
            model.id,
            task.label(),
            model.context_window / 1000,
            model.capabilities.tools,
            model.local,
            model.input_cost_per_million
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderCapabilities;

    fn model(id: &str, context: u32, cost: f64, local: bool) -> ModelProfile {
        ModelProfile {
            provider: "test".into(),
            id: id.into(),
            display_name: id.into(),
            context_window: context,
            max_output_tokens: 4096,
            capabilities: ProviderCapabilities {
                tools: true,
                structured_output: true,
                ..Default::default()
            },
            input_cost_per_million: Some(cost),
            output_cost_per_million: Some(cost),
            local,
            family: String::new(),
            latency_ms: Some(100),
            reliability: Some(0.8),
            notes: String::new(),
        }
    }

    #[test]
    fn cheapest_capable_prefers_low_cost() {
        let router = Router::new(
            vec![
                model("expensive", 128_000, 10.0, false),
                model("cheap", 32_000, 0.1, false),
            ],
            RoutingStrategy::CheapestCapable,
        );
        let decision = router
            .choose(TaskKind::SimpleEdit, 1000, true, false, None)
            .unwrap();
        assert_eq!(decision.model.id, "cheap");
    }

    #[test]
    fn escalation_moves_to_a_higher_quality_model_only() {
        let router = Router::new(
            vec![
                model("weak", 32_000, 0.1, false),
                model("strong", 200_000, 5.0, false),
            ],
            RoutingStrategy::Balanced,
        );
        assert_eq!(router.escalate("test/weak").unwrap().id, "strong");
        assert!(router.escalate("test/strong").is_none());
    }

    #[test]
    fn local_first_prefers_local() {
        let router = Router::new(
            vec![
                model("cloud", 128_000, 1.0, false),
                model("local", 32_000, 0.0, true),
            ],
            RoutingStrategy::LocalFirst,
        );
        let decision = router
            .choose(TaskKind::Debugging, 1000, true, false, None)
            .unwrap();
        assert_eq!(decision.model.id, "local");
    }
}
