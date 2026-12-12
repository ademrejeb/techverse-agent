//! Reproducible micro-benchmark for context assembly. This measures the Rust
//! context engine only; it is not an LLM latency benchmark.

use std::time::Instant;

use tv_core::models::{Message, ToolDefinition};
use tv_core::token::{build_context, ContextBudget, ContextInput};

fn main() {
    let history: Vec<Message> = (0..10_000)
        .map(|index| Message::user(format!("message {index}: {}", "context ".repeat(30))))
        .collect();
    let tools: Vec<ToolDefinition> = (0..16)
        .map(|index| ToolDefinition {
            name: format!("tool_{index}"),
            description: "A representative tool description for budgeting.".into(),
            parameters: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}}),
        })
        .collect();
    let budget = ContextBudget {
        max_context: 32_000,
        target_utilization: 0.7,
        reserve_output: 2_000,
    };
    let started = Instant::now();
    let pack = build_context(
        ContextInput {
            system: "You are an engineering agent. Follow the policy.",
            history: &history,
            task: Some("Current task"),
            tools: &tools,
            memories: &[],
        },
        &budget,
    )
    .expect("context should fit");
    let elapsed = started.elapsed();
    println!(
        "context_bench: {} messages in, {} kept, {} dropped, {} tokens used / {} budget, {:?}",
        history.len(),
        pack.messages.len(),
        pack.dropped_messages,
        pack.used_tokens,
        pack.budget_tokens,
        elapsed
    );
}
