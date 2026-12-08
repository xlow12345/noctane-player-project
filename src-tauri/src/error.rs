use noctane_music_core::error::{CatalogError, CatalogErrorKind};
use serde::{Serialize, Serializer};
use std::fmt;

/// Error type returned by every Tauri command. Serialized as a plain,
/// human-readable string so the frontend can show it directly.
#[derive(Debug)]
pub enum AppError {
    Database(String),
    Io(String),
    Scan(String),
    NotFound(String),
    /// The network (or a provider's server) could not be reached.
    Network(String),
    /// A provider answered, but with an error or unusable data.
    Provider(String),
    /// The audio engine could not play or control audio.
    Player(String),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Database(m) => write!(f, "Database error: {m}"),
            AppError::Io(m) => write!(f, "File system error: {m}"),
            AppError::Scan(m) => write!(f, "Library scan error: {m}"),
            AppError::NotFound(m) => write!(f, "Not found: {m}"),
            AppError::Network(m) => write!(f, "Network error: {m}"),
            AppError::Provider(m) => write!(f, "Provider error: {m}"),
            AppError::Player(m) => write!(f, "Audio engine: {m}"),
        }
    }
}

impl std::error::Error for AppError {}

impl AppError {
    /// The message without the "Network error:" style prefix, for composing new errors.
    pub fn message(&self) -> &str {
        match self {
            AppError::Database(m)
            | AppError::Io(m)
            | AppError::Scan(m)
            | AppError::NotFound(m)
            | AppError::Network(m)
            | AppError::Provider(m)
            | AppError::Player(m) => m,
        }
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Database(e.to_string())
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Io(e.to_string())
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl From<CatalogError> for AppError {
    fn from(e: CatalogError) -> Self {
        match e.kind {
            CatalogErrorKind::Database => AppError::Database(e.message),
            CatalogErrorKind::Network => AppError::Network(e.message),
            CatalogErrorKind::Provider | CatalogErrorKind::Unsupported => {
                AppError::Provider(e.message)
            }
            CatalogErrorKind::NotFound => AppError::NotFound(e.message),
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;
    use noctane_music_core::error::{CatalogError, CatalogErrorKind};

    fn assert_conversion(
        catalog: CatalogError,
        expected_kind: CatalogErrorKind,
        expected_message: &str,
        expected_display: &str,
    ) {
        let app: AppError = catalog.into();
        match (&app, &expected_kind) {
            (AppError::Database(_), CatalogErrorKind::Database)
            | (AppError::Network(_), CatalogErrorKind::Network)
            | (AppError::Provider(_), CatalogErrorKind::Provider)
            | (AppError::Provider(_), CatalogErrorKind::Unsupported)
            | (AppError::NotFound(_), CatalogErrorKind::NotFound) => {}
            _ => panic!("unexpected AppError variant: {app:?}"),
        }
        assert_eq!(app.message(), expected_message);
        assert_eq!(app.to_string(), expected_display);
        let serialized = serde_json::to_string(&app).expect("serialize AppError");
        assert_eq!(serialized, serde_json::to_string(expected_display).unwrap());
    }

    #[test]
    fn converts_database_catalog_error() {
        assert_conversion(
            CatalogError::database("disk I/O error"),
            CatalogErrorKind::Database,
            "disk I/O error",
            "Database error: disk I/O error",
        );
    }

    #[test]
    fn converts_network_catalog_error() {
        assert_conversion(
            CatalogError::network("timed out after 10s"),
            CatalogErrorKind::Network,
            "timed out after 10s",
            "Network error: timed out after 10s",
        );
    }

    #[test]
    fn converts_provider_catalog_error() {
        assert_conversion(
            CatalogError::provider("invalid response payload"),
            CatalogErrorKind::Provider,
            "invalid response payload",
            "Provider error: invalid response payload",
        );
    }

    #[test]
    fn converts_not_found_catalog_error() {
        assert_conversion(
            CatalogError::not_found("release mbid abc123"),
            CatalogErrorKind::NotFound,
            "release mbid abc123",
            "Not found: release mbid abc123",
        );
    }

    #[test]
    fn converts_unsupported_catalog_error() {
        assert_conversion(
            CatalogError::unsupported("SoundCloud", "track search"),
            CatalogErrorKind::Unsupported,
            "SoundCloud doesn't support track search",
            "Provider error: SoundCloud doesn't support track search",
        );
    }
}
