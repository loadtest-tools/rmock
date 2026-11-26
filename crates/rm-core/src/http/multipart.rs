// SPDX-License-Identifier: Apache-2.0

use super::{Entity, Headers};

/// One part of a `multipart/*` request body.
#[derive(Clone, Debug, PartialEq)]
pub struct MultipartPart {
    /// Form field name from `Content-Disposition`.
    pub name: Option<String>,
    /// File name from `Content-Disposition`.
    pub file_name: Option<String>,
    /// Part headers.
    pub headers: Headers,
    /// Part body.
    pub body: Entity,
}

impl MultipartPart {
    /// Creates a multipart part.
    pub fn new(
        name: Option<String>,
        file_name: Option<String>,
        headers: Headers,
        body: Entity,
    ) -> Self {
        Self {
            name,
            file_name,
            headers,
            body,
        }
    }

    /// Returns the part body as text when available.
    pub fn body_as_string(&self) -> Option<&str> {
        self.body.as_text()
    }
}
