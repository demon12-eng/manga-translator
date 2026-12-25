use thiserror::Error;

pub type Result<T, E = BackendError> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum BackendError {
    /// Stops the whole run: the key is missing or was rejected.
    #[error("{0} Check the API key in Settings.")]
    Auth(String),
    #[error("Blocked by local-only mode: {0}")]
    Blocked(String),
    #[error("{host} returned HTTP {status}: {body}")]
    Http { host: String, status: u16, body: String },
    #[error("Could not reach {host}: {cause}")]
    Connect { host: String, cause: String },
    #[error("The model's reply could not be used: {0}")]
    BadReply(String),
    #[error("The model declined this request: {0}")]
    Refused(String),
    /// The server lacks something the request cannot do without.
    #[error("This server cannot run the story check, which needs {0}. Use the built-in server or a llama.cpp server on this computer.")]
    Unsupported(String),
    #[error("Cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

impl BackendError {
    /// Errors that make every further page fail the same way.
    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::Auth(_) | Self::Blocked(_) | Self::Unsupported(_) | Self::Cancelled)
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Http { status, .. } => *status == 429 || *status >= 500,
            Self::Connect { .. } => true,
            _ => false,
        }
    }
}

impl From<anyhow::Error> for BackendError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(format!("{e:#}"))
    }
}

impl From<ort::Error> for BackendError {
    fn from(e: ort::Error) -> Self {
        Self::Other(format!("ONNX Runtime: {e}"))
    }
}

impl From<std::io::Error> for BackendError {
    fn from(e: std::io::Error) -> Self {
        Self::Other(e.to_string())
    }
}
