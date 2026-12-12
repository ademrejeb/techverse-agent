//! Adapters for the existing TechVerse ecosystem. Each adapter uses an
//! external contract (CLI JSON or HTTP) instead of copying another project's
//! implementation.

pub mod command;
pub mod replay;
pub mod techverse;
pub mod trics;
pub mod vaulta;

pub use command::{CommandRunner, IntegrationStatus};
pub use replay::{events_from_envelopes, LocalRecorder, ReplayAdapter, ReplayEvent};
pub use techverse::{EngineReport, TechverseEngineAdapter};
pub use trics::TricsAdapter;
pub use vaulta::{VaultaAdapter, VaultaCommand, VaultaSearch};

use tv_core::config::IntegrationsConfig;

#[derive(Clone)]
pub struct Integrations {
    pub vaulta: VaultaAdapter,
    pub trics: TricsAdapter,
    pub techverse: TechverseEngineAdapter,
    pub replay: ReplayAdapter,
}

impl Integrations {
    pub fn from_config(config: &IntegrationsConfig) -> Self {
        Self {
            vaulta: VaultaAdapter::new(&config.vaulta),
            trics: TricsAdapter::new(&config.trics),
            techverse: TechverseEngineAdapter::new(&config.techverse_engine),
            replay: ReplayAdapter::new(&config.replay),
        }
    }

    pub fn statuses(&self) -> Vec<IntegrationStatus> {
        vec![
            self.vaulta.status(),
            self.trics.status(),
            self.techverse.status(),
        ]
    }
}
