//! Agent execution runtime: stateful model/tool loop, context assembly,
//! approvals, verification, skills and event recording.

pub mod agent;
pub mod approval;
pub mod hooks;
pub mod journal;
pub mod local;
pub mod lsp;
pub mod mcp;
pub mod patch;
pub mod sandbox;
pub mod skills;
pub mod tools;
pub mod validate;

pub use agent::{normalize_conversation, AgentRuntime, RunOptions, RuntimeOptions};
pub use approval::{ApprovalRequest, Approver, AutoApprover, DenyApprover};
pub use journal::{FileJournal, UndoReport};
pub use local::{detect as detect_hardware, recommendation, Hardware};
pub use sandbox::{SandboxOutput, SandboxPolicy};
pub use skills::{Skill, SkillRegistry};
pub use tools::{Tool, ToolContext, ToolRegistry};
