// SPDX-License-Identifier: Apache-2.0

use std::{fmt, str::FromStr};

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Path, UrlError};

/// A path template such as `/users/{id}` or `/files/{name}`.
#[derive(Clone, Debug)]
pub struct PathTemplate {
    raw: String,
    segments: Vec<TemplateSegment>,
}

#[derive(Clone, Debug)]
enum TemplateSegment {
    Literal(String),
    Param {
        name: String,
        pattern: Option<Regex>,
    },
    /// A trailing `**` segment that captures the remaining path.
    Wildcard {
        name: String,
    },
}

impl PathTemplate {
    /// Parses a path template.
    pub fn parse(raw: impl Into<String>) -> Result<Self, UrlError> {
        let raw = raw.into();
        if !raw.starts_with('/') || raw.contains('?') || raw.contains('#') {
            return Err(UrlError::InvalidPath(raw));
        }

        let trimmed = raw.trim_start_matches('/');
        let mut segments = Vec::new();
        if !trimmed.is_empty() {
            let raw_segments: Vec<&str> = trimmed.split('/').collect();
            for (index, segment) in raw_segments.iter().enumerate() {
                if *segment == "**" {
                    if index + 1 != raw_segments.len() {
                        return Err(UrlError::InvalidPath(raw));
                    }
                    segments.push(TemplateSegment::Wildcard {
                        name: "0".to_owned(),
                    });
                } else {
                    segments.push(parse_segment(segment, &raw)?);
                }
            }
        }

        Ok(Self { raw, segments })
    }

    /// Returns the raw template.
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Matches a path and returns captured parameters.
    pub fn captures(&self, path: &Path) -> Option<Vec<(String, String)>> {
        let trimmed = path.as_str().trim_start_matches('/');
        let actual: Vec<&str> = if trimmed.is_empty() {
            Vec::new()
        } else {
            trimmed.split('/').collect()
        };

        let wildcard = self
            .segments
            .last()
            .is_some_and(|segment| matches!(segment, TemplateSegment::Wildcard { .. }));
        if (!wildcard && actual.len() != self.segments.len())
            || (wildcard && actual.len() < self.segments.len())
        {
            return None;
        }

        let mut captures = Vec::new();
        for (index, template) in self.segments.iter().enumerate() {
            match template {
                TemplateSegment::Literal(literal) => {
                    if actual.get(index).is_none_or(|value| *value != literal) {
                        return None;
                    }
                }
                TemplateSegment::Param { name, pattern } => {
                    let actual = actual.get(index)?;
                    let matches = match pattern {
                        Some(pattern) => pattern.is_match(actual),
                        None => !actual.is_empty(),
                    };
                    if !matches {
                        return None;
                    }
                    captures.push((name.clone(), (*actual).to_owned()));
                }
                TemplateSegment::Wildcard { name } => {
                    let remaining = actual[index..].join("/");
                    if remaining.is_empty() {
                        return None;
                    }
                    captures.push((name.clone(), remaining));
                }
            }
        }

        Some(captures)
    }

    /// Returns true when the path matches.
    pub fn matches(&self, path: &Path) -> bool {
        self.captures(path).is_some()
    }
}

fn parse_segment(segment: &str, template: &str) -> Result<TemplateSegment, UrlError> {
    if !(segment.starts_with('{') && segment.ends_with('}')) {
        return Ok(TemplateSegment::Literal(segment.to_owned()));
    }

    let inner = &segment[1..segment.len() - 1];
    let (name, custom_pattern) = match inner.split_once(':') {
        Some((name, pattern)) => (name.trim(), Some(pattern)),
        None => (inner.trim(), None),
    };

    if name.is_empty() {
        return Err(UrlError::InvalidPath(template.to_owned()));
    }

    let pattern = match custom_pattern {
        Some(pattern) => Some(
            Regex::new(&format!("^(?:{pattern})$"))
                .map_err(|_| UrlError::InvalidPath(template.to_owned()))?,
        ),
        None => None,
    };

    Ok(TemplateSegment::Param {
        name: name.to_owned(),
        pattern,
    })
}

impl fmt::Display for PathTemplate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.raw)
    }
}

impl FromStr for PathTemplate {
    type Err = UrlError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl From<PathTemplate> for String {
    fn from(value: PathTemplate) -> Self {
        value.raw
    }
}

impl Serialize for PathTemplate {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PathTemplate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::PathTemplate;
    use crate::Path;

    #[test]
    fn captures_simple_parameters() {
        let template = PathTemplate::parse("/users/{id}/orders/{order}").expect("template");
        let path = Path::parse("/users/42/orders/abc").expect("path");
        assert_eq!(
            template.captures(&path),
            Some(vec![
                ("id".to_owned(), "42".to_owned()),
                ("order".to_owned(), "abc".to_owned())
            ])
        );
    }

    #[test]
    fn rejects_non_matching_literals() {
        let template = PathTemplate::parse("/users/{id}").expect("template");
        assert!(!template.matches(&Path::parse("/accounts/42").expect("path")));
        assert!(!template.matches(&Path::parse("/users/42/extra").expect("path")));
    }

    #[test]
    fn supports_custom_segment_patterns() {
        let template = PathTemplate::parse("/files/{name:[a-z]+\\.txt}").expect("template");
        assert!(template.matches(&Path::parse("/files/report.txt").expect("path")));
        assert!(!template.matches(&Path::parse("/files/report.csv").expect("path")));
    }

    #[test]
    fn trailing_wildcard_captures_remaining_segments() {
        let template = PathTemplate::parse("/files/**").expect("template");
        assert_eq!(
            template.captures(&Path::parse("/files/a/b.txt").expect("path")),
            Some(vec![("0".to_owned(), "a/b.txt".to_owned())])
        );
        assert_eq!(
            template.captures(&Path::parse("/files/body.txt").expect("path")),
            Some(vec![("0".to_owned(), "body.txt".to_owned())])
        );
        assert!(!template.matches(&Path::parse("/files").expect("path")));
        assert!(!template.matches(&Path::parse("/files/").expect("path")));
    }

    #[test]
    fn wildcard_must_be_last() {
        assert!(PathTemplate::parse("/files/**/x").is_err());
    }
}
