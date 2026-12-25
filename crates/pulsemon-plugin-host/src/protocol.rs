use serde::{Deserialize, Serialize};

/// NDJSON request frames written by the PulseMon host to a plugin's stdin.
#[derive(Debug, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HostMessage {
    Handshake { protocol: u32 },
    Poll { seq: u64 },
    Shutdown,
}

/// NDJSON response frames written by a plugin to stdout.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PluginMessage {
    Manifest {
        id: String,
        #[serde(default)]
        description: String,
    },
    Sample {
        seq: u64,
        metrics: Vec<WireMetric>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Deserialize)]
pub struct WireMetric {
    pub key: String,
    pub label: String,
    #[serde(default = "default_category")]
    pub category: String,
    pub value: WireValue,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub chart: String,
}

fn default_category() -> String {
    "Plugin".to_string()
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum WireValue {
    Float(f64),
    Bool(bool),
    Text(String),
}
