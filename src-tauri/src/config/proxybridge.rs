use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProxyBridgeRule {
    pub process_name: String,
    pub target_hosts: String,
    pub target_ports: String,
    pub protocol: String,
    pub action: String,
}
