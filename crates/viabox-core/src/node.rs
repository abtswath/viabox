use super::Id;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: Id,
    pub name: String,
    pub protocol: String,
    pub server: String,
    pub port: u16,
    pub credential: String,
    pub cipher: String,
    pub flow: String,
    pub tls: Option<NodeTls>,
    pub transport: Option<NodeTransport>,
    pub source: Option<Id>,
    #[serde(skip)]
    pub delay: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct NodeTls {
    pub server_name: String,
    pub insecure: bool,
    pub fingerprint: String,
    pub reality: Option<NodeReality>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct NodeReality {
    pub public_key: String,
    pub short_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum NodeTransport {
    WebSocket { path: String, host: String },
    Grpc { service_name: String },
}
