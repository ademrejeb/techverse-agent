use thiserror::Error;

pub type TvResult<T> = Result<T, TvError>;

#[derive(Debug, Error)]
pub enum TvError {
    #[error("configuration: {0}")]
    Config(String),
    #[error("provider: {0}")]
    Provider(String),
    #[error("tool: {0}")]
    Tool(String),
    #[error("policy: {0}")]
    Policy(String),
    #[error("budget: {0}")]
    Budget(String),
    #[error("integration: {0}")]
    Integration(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("cancelled")]
    Cancelled,
    #[error("serialization: {0}")]
    Serialization(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl From<serde_json::Error> for TvError {
    fn from(value: serde_json::Error) -> Self {
        TvError::Serialization(value.to_string())
    }
}

impl From<toml::de::Error> for TvError {
    fn from(value: toml::de::Error) -> Self {
        TvError::Config(value.to_string())
    }
}

impl From<toml::ser::Error> for TvError {
    fn from(value: toml::ser::Error) -> Self {
        TvError::Config(value.to_string())
    }
}
