//! Agent execution runtime: stateful model/tool loop, context assembly,
//! approvals, verification, skills and event recording.

pub mod agent;
pub mod approval;
pub mod local;
pub mod mcp;
pub mod sandbox;
pub mod skills;
pub mod tools;

pub use agent::{normalize_conversation, AgentRuntime, RunOptions, RuntimeOptions};
pub use approval::{ApprovalRequest, Approver, AutoApprover, DenyApprover};
pub use local::{detect as detect_hardware, recommendation, Hardware};
pub use sandbox::{SandboxOutput, SandboxPolicy};
pub use skills::{Skill, SkillRegistry};
pub use tools::{Tool, ToolContext, ToolRegistry};
