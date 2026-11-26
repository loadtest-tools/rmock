// SPDX-License-Identifier: Apache-2.0

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Compression applied to an entity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Compression {
    /// No compression.
    #[default]
    None,
    /// Gzip compression.
    Gzip,
}

/// Logical format of a body.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyFormat {
    /// Plain text.
    #[default]
    Text,
    /// JSON.
    Json,
    /// XML.
    Xml,
    /// Binary data.
    Binary,
}

/// A request or response body.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Entity {
    /// An empty body.
    #[default]
    Empty,
    /// Inline text data.
    Text {
        /// Body text.
        data: String,
        /// Optional charset.
        charset: Option<String>,
        /// Compression.
        compression: Compression,
        /// Logical format.
        format: BodyFormat,
    },
    /// Inline JSON.
    Json(Value),
    /// Binary data.
    Binary(Vec<u8>),
    /// A file reference, resolved by the response engine.
    File(PathBuf),
    /// A blob-store reference.
    BlobRef(String),
}

impl Entity {
    /// Creates an empty entity.
    pub fn empty() -> Self {
        Self::Empty
    }

    /// Creates a plain text entity.
    pub fn text(data: impl Into<String>) -> Self {
        Self::Text {
            data: data.into(),
            charset: None,
            compression: Compression::None,
            format: BodyFormat::Text,
        }
    }

    /// Creates a text entity with an explicit logical format.
    pub fn text_with_format(data: impl Into<String>, format: BodyFormat) -> Self {
        Self::Text {
            data: data.into(),
            charset: None,
            compression: Compression::None,
            format,
        }
    }

    /// Creates a text entity with an explicit charset.
    pub fn text_with_charset(data: impl Into<String>, charset: impl Into<String>) -> Self {
        Self::Text {
            data: data.into(),
            charset: Some(charset.into()),
            compression: Compression::None,
            format: BodyFormat::Text,
        }
    }

    /// Creates a JSON entity.
    pub fn json(value: Value) -> Self {
        Self::Json(value)
    }

    /// Creates a binary entity.
    pub fn binary(bytes: Vec<u8>) -> Self {
        Self::Binary(bytes)
    }

    /// Creates a file reference.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self::File(path.into())
    }

    /// Creates a blob-store reference.
    pub fn blob_ref(key: impl Into<String>) -> Self {
        Self::BlobRef(key.into())
    }

    /// Returns true when the entity carries no data.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Text { data, .. } => data.is_empty(),
            Self::Json(_) => false,
            Self::Binary(bytes) => bytes.is_empty(),
            Self::File(_) | Self::BlobRef(_) => false,
        }
    }

    /// Returns true when the entity is binary.
    pub fn is_binary(&self) -> bool {
        matches!(self, Self::Binary(_))
    }

    /// Returns inline text when available.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { data, .. } => Some(data),
            _ => None,
        }
    }

    /// Returns inline JSON when available.
    pub fn as_json(&self) -> Option<&Value> {
        match self {
            Self::Json(value) => Some(value),
            _ => None,
        }
    }

    /// Returns inline bytes when available.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Binary(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// Returns the compression mode.
    pub fn compression(&self) -> Compression {
        match self {
            Self::Text { compression, .. } => *compression,
            _ => Compression::None,
        }
    }

    /// Returns the logical format when known.
    pub fn format(&self) -> Option<BodyFormat> {
        match self {
            Self::Text { format, .. } => Some(*format),
            Self::Json(_) => Some(BodyFormat::Json),
            Self::Binary(_) => Some(BodyFormat::Binary),
            Self::Empty | Self::File(_) | Self::BlobRef(_) => None,
        }
    }

    /// Returns the charset when available.
    pub fn charset(&self) -> Option<&str> {
        match self {
            Self::Text { charset, .. } => charset.as_deref(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{BodyFormat, Compression, Entity};

    #[test]
    fn text_constructor_sets_defaults() {
        let entity = Entity::text("hello");
        assert_eq!(entity.as_text(), Some("hello"));
        assert_eq!(entity.format(), Some(BodyFormat::Text));
        assert_eq!(entity.compression(), Compression::None);
    }

    #[test]
    fn json_and_binary_are_detected() {
        let entity = Entity::json(json!({ "a": 1 }));
        assert_eq!(entity.as_json(), Some(&json!({ "a": 1 })));
        assert!(!entity.is_binary());
    }

    #[test]
    fn empty_detection_covers_values() {
        assert!(Entity::empty().is_empty());
        assert!(Entity::text("").is_empty());
        assert!(!Entity::text("x").is_empty());
        assert!(Entity::binary(Vec::new()).is_empty());
    }
}
