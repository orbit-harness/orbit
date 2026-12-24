use serde_json::{Map, Value, json};
use thiserror::Error;

/// Exit codes defined by `orbit/PROTOCOL.md` §2.2.
pub const EXIT_OK: i32 = 0;
pub const EXIT_INVALID: i32 = 2;
pub const EXIT_CONFLICT: i32 = 3;
pub const EXIT_LOCK_BUSY: i32 = 4;

#[derive(Debug, Error)]
#[error("{message}")]
pub struct OrbitError {
    pub message: String,
    pub code: i32,
    pub details: Map<String, Value>,
}

impl OrbitError {
    pub fn new(message: impl Into<String>, code: i32) -> Self {
        Self {
            message: message.into(),
            code,
            details: Map::new(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(message, EXIT_INVALID)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(message, EXIT_CONFLICT)
    }

    pub fn lock_busy(message: impl Into<String>) -> Self {
        Self::new(message, EXIT_LOCK_BUSY)
    }

    pub fn read_only(message: impl Into<String>) -> Self {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("read_only"));
        Self::new(message, EXIT_INVALID).with_details(details)
    }

    pub fn is_read_only(&self) -> bool {
        self.details.get("code").and_then(|v| v.as_str()) == Some("read_only")
    }

    pub fn with_details(mut self, details: Map<String, Value>) -> Self {
        self.details = details;
        self
    }

    pub fn to_json_payload(&self) -> Value {
        let mut map = Map::new();
        map.insert("error".to_string(), json!(self.message));
        map.insert("exit_code".to_string(), json!(self.code));
        for (k, v) in &self.details {
            map.insert(k.clone(), v.clone());
        }
        Value::Object(map)
    }
}

impl From<std::io::Error> for OrbitError {
    fn from(err: std::io::Error) -> Self {
        Self::invalid(err.to_string())
    }
}
