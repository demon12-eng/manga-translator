//! Everything that runs a model or touches the network.
//!
//! All outbound HTTP goes through [`netgate::NetGate`]; no other module may
//! build an HTTP client.

pub mod chat;
pub mod error;
pub mod llama_server;
pub mod netgate;
pub mod onnx;
pub mod secrets;
pub mod translate;
pub mod vision;

pub use error::{BackendError, Result};
