//! TechVerse agent core: domain contracts, configuration, routing, budgets,
//! credentials and policy. No provider, tool or UI implementation lives here.

pub mod config;
pub mod credentials;
pub mod error;
pub mod events;
pub mod models;
pub mod paths;
pub mod policy;
pub mod provider;
pub mod router;
pub mod token;
pub mod util;

pub use config::Config;
pub use error::{TvError, TvResult};
pub use models::*;
pub use paths::Paths;
pub use provider::{Provider, StreamEvent};
pub use router::Router;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
