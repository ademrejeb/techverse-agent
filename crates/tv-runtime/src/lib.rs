//! Agent execution runtime: stateful model/tool loop, context assembly,
//! approvals, verification, skills and event recording.

pub mod agent;
pub mod approval;
pub mod mcp;
pub mod skills;
pub mod tools;

pub use agent::{normalize_conversation, AgentRuntime, RunOptions, RuntimeOptions};
pub use approval::{ApprovalRequest, Approver, AutoApprover, DenyApprover};
pub use skills::{Skill, SkillRegistry};
pub use tools::{Tool, ToolContext, ToolRegistry};
