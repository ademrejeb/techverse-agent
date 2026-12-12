use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{TvError, TvResult};
use crate::models::{Message, ToolDefinition, Usage};

/// Conservative estimate for providers without a tokenizer. One token is
/// roughly four characters for prose and less for code, so this intentionally
/// rounds up.
pub fn estimate_text(text: &str) -> u32 {
    let chars = text.chars().count() as u32;
    chars.div_ceil(4) + 1
}

pub fn estimate_message(message: &Message) -> u32 {
    let mut tokens = 4 + estimate_text(&message.content);
    for call in &message.tool_calls {
        tokens += 6 + estimate_text(&call.name) + estimate_text(&call.arguments.to_string());
    }
    tokens
}

pub fn estimate_messages(messages: &[Message]) -> u32 {
    messages.iter().map(estimate_message).sum::<u32>() + 2
}

pub fn estimate_tools(tools: &[ToolDefinition]) -> u32 {
    tools
        .iter()
        .map(|tool| {
            8 + estimate_text(&tool.name)
                + estimate_text(&tool.description)
                + estimate_text(&tool.parameters.to_string())
        })
        .sum()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextBudget {
    pub max_context: u32,
    pub target_utilization: f32,
    pub reserve_output: u32,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            max_context: 32_000,
            target_utilization: 0.7,
            reserve_output: 2_000,
        }
    }
}

impl ContextBudget {
    pub fn input_limit(&self) -> u32 {
        ((self.max_context as f32 * self.target_utilization).floor() as u32)
            .saturating_sub(self.reserve_output)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextPack {
    pub messages: Vec<Message>,
    pub used_tokens: u32,
    pub budget_tokens: u32,
    pub dropped_messages: usize,
    pub sections: BTreeMap<String, u32>,
}

pub struct ContextInput<'a> {
    pub system: &'a str,
    pub history: &'a [Message],
    pub task: Option<&'a str>,
    pub tools: &'a [ToolDefinition],
    pub memories: &'a [String],
}

/// Build a bounded context. The current task is never dropped; history is
/// trimmed oldest-first; memories are included only while they fit.
pub fn build_context(input: ContextInput<'_>, budget: &ContextBudget) -> TvResult<ContextPack> {
    let limit = budget.input_limit();
    let mut sections = BTreeMap::new();
    let system = Message::system(input.system);
    let task = input.task.map(Message::user);
    let mut used = estimate_tools(input.tools)
        + estimate_message(&system)
        + task.as_ref().map(estimate_message).unwrap_or(0);
    sections.insert("system".into(), estimate_message(&system));
    if let Some(task) = &task {
        sections.insert("task".into(), estimate_message(task));
    }
    sections.insert("tools".into(), estimate_tools(input.tools));
    if used > limit {
        return Err(TvError::Budget(format!(
            "system/task/tool definitions require {used} tokens, exceeding input budget {limit}; reduce tools or context max"
        )));
    }

    let mut memory_messages = Vec::new();
    for memory in input.memories {
        let message = Message::system(format!("Relevant memory:\n{memory}"));
        let cost = estimate_message(&message);
        if used + cost > limit {
            break;
        }
        used += cost;
        *sections.entry("memory".into()).or_insert(0) += cost;
        memory_messages.push(message);
    }

    let mut history = Vec::new();
    let mut dropped = 0usize;
    for message in input.history.iter().rev() {
        let cost = estimate_message(message);
        if used + cost > limit {
            dropped += 1;
            continue;
        }
        used += cost;
        *sections.entry("history".into()).or_insert(0) += cost;
        history.push(message.clone());
    }
    history.reverse();

    let mut messages = vec![system];
    messages.extend(memory_messages);
    messages.extend(history);
    if let Some(task) = task {
        messages.push(task);
    }
    Ok(ContextPack {
        messages,
        used_tokens: used,
        budget_tokens: limit,
        dropped_messages: dropped,
        sections,
    })
}

#[derive(Debug, Clone, Default)]
pub struct BudgetTracker {
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub tool_calls: u32,
    pub iterations: u32,
    pub cost_usd: f64,
    pub max_tokens: u32,
    pub max_cost_usd: Option<f64>,
    pub max_tool_calls: u32,
    pub max_iterations: u32,
}

impl BudgetTracker {
    pub fn new(
        max_tokens: u32,
        max_cost_usd: Option<f64>,
        max_tool_calls: u32,
        max_iterations: u32,
    ) -> Self {
        Self {
            max_tokens,
            max_cost_usd,
            max_tool_calls,
            max_iterations,
            ..Default::default()
        }
    }

    pub fn add_usage(&mut self, usage: Usage, cost: Option<f64>) -> TvResult<()> {
        self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        if let Some(cost) = cost.or(usage.cost_usd) {
            self.cost_usd += cost;
        }
        if self.input_tokens + self.output_tokens > self.max_tokens {
            return Err(TvError::Budget(format!(
                "token budget exceeded: {}/{} tokens",
                self.input_tokens + self.output_tokens,
                self.max_tokens
            )));
        }
        if let Some(max) = self.max_cost_usd {
            if self.cost_usd > max {
                return Err(TvError::Budget(format!(
                    "cost budget exceeded: ${:.4}/${:.4}",
                    self.cost_usd, max
                )));
            }
        }
        Ok(())
    }

    pub fn record_iteration(&mut self) -> TvResult<()> {
        self.iterations += 1;
        if self.iterations > self.max_iterations {
            return Err(TvError::Budget(format!(
                "iteration limit exceeded ({})",
                self.max_iterations
            )));
        }
        Ok(())
    }

    pub fn record_tool_call(&mut self) -> TvResult<()> {
        self.tool_calls += 1;
        if self.tool_calls > self.max_tool_calls {
            return Err(TvError::Budget(format!(
                "tool-call limit exceeded ({})",
                self.max_tool_calls
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_is_preserved_when_history_is_trimmed() {
        let history: Vec<Message> = (0..40)
            .map(|i| Message::user(format!("history {i} {}", "x".repeat(400))))
            .collect();
        let budget = ContextBudget {
            max_context: 4_000,
            target_utilization: 0.7,
            reserve_output: 500,
        };
        let pack = build_context(
            ContextInput {
                system: "system",
                history: &history,
                task: Some("CURRENT TASK"),
                tools: &[],
                memories: &[],
            },
            &budget,
        )
        .unwrap();
        assert_eq!(pack.messages.last().unwrap().content, "CURRENT TASK");
        assert!(pack.dropped_messages > 0);
        assert!(pack.used_tokens <= budget.input_limit());
    }

    #[test]
    fn budget_limits_are_enforced() {
        let mut tracker = BudgetTracker::new(100, None, 1, 1);
        assert!(tracker
            .add_usage(
                Usage {
                    input_tokens: 80,
                    output_tokens: 30,
                    cost_usd: None
                },
                None
            )
            .is_err());
        assert!(tracker.record_tool_call().is_ok());
        assert!(tracker.record_tool_call().is_err());
    }
}
