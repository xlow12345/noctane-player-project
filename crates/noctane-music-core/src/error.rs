use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogErrorKind {
    Database,
    Network,
    Provider,
    NotFound,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError {
    pub kind: CatalogErrorKind,
    pub message: String,
}

pub type CatalogResult<T> = Result<T, CatalogError>;

impl CatalogError {
    pub fn database(message: impl Into<String>) -> Self {
        Self {
            kind: CatalogErrorKind::Database,
            message: message.into(),
        }
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self {
            kind: CatalogErrorKind::Network,
            message: message.into(),
        }
    }

    pub fn provider(message: impl Into<String>) -> Self {
        Self {
            kind: CatalogErrorKind::Provider,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            kind: CatalogErrorKind::NotFound,
            message: message.into(),
        }
    }

    pub fn unsupported(provider: impl fmt::Display, what: impl fmt::Display) -> Self {
        Self {
            kind: CatalogErrorKind::Unsupported,
            message: format!("{provider} doesn't support {what}"),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            CatalogErrorKind::Database => write!(f, "Database error: {}", self.message),
            CatalogErrorKind::Network => write!(f, "Network error: {}", self.message),
            CatalogErrorKind::Provider | CatalogErrorKind::Unsupported => {
                write!(f, "Provider error: {}", self.message)
            }
            CatalogErrorKind::NotFound => write!(f, "Not found: {}", self.message),
        }
    }
}

impl std::error::Error for CatalogError {}
