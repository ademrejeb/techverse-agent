use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tv_core::models::RiskLevel;
use tv_core::TvResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub tool: String,
    pub summary: String,
    pub risk: RiskLevel,
    pub command: Option<String>,
    pub path: Option<String>,
}

#[async_trait]
pub trait Approver: Send + Sync {
    async fn approve(&self, request: &ApprovalRequest) -> TvResult<bool>;
}

pub struct AutoApprover {
    pub allow: bool,
}

#[async_trait]
impl Approver for AutoApprover {
    async fn approve(&self, _request: &ApprovalRequest) -> TvResult<bool> {
        Ok(self.allow)
    }
}

pub struct DenyApprover;

#[async_trait]
impl Approver for DenyApprover {
    async fn approve(&self, _request: &ApprovalRequest) -> TvResult<bool> {
        Ok(false)
    }
}
