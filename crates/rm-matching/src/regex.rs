// SPDX-License-Identifier: Apache-2.0

use fancy_regex::Regex as FancyRegex;
use regex::Regex as StandardRegex;

use crate::PatternError;

const MAX_REGEX_LENGTH: usize = 4096;

#[derive(Clone, Debug)]
enum CompiledRegex {
    Standard(StandardRegex),
    Fancy(FancyRegex),
}

/// A regex that prefers the linear `regex` engine and falls back to
/// `fancy-regex` for backreferences and lookaround.
#[derive(Clone, Debug)]
pub struct RegexSource {
    source: String,
    compiled: CompiledRegex,
}

impl RegexSource {
    /// Compiles a regex.
    pub fn new(source: impl Into<String>) -> Result<Self, PatternError> {
        let source = source.into();
        if source.len() > MAX_REGEX_LENGTH {
            return Err(PatternError::new(format!(
                "regex is longer than {MAX_REGEX_LENGTH} bytes"
            )));
        }

        if let Ok(compiled) = StandardRegex::new(&source) {
            return Ok(Self {
                source,
                compiled: CompiledRegex::Standard(compiled),
            });
        }

        let compiled = FancyRegex::new(&source)
            .map_err(|error| PatternError::new(format!("invalid regex: {error}")))?;
        Ok(Self {
            source,
            compiled: CompiledRegex::Fancy(compiled),
        })
    }

    /// Returns the original regex string.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Returns true when the regex matches anywhere in the input.
    pub fn is_match(&self, value: &str) -> bool {
        match &self.compiled {
            CompiledRegex::Standard(regex) => regex.is_match(value),
            CompiledRegex::Fancy(regex) => regex.is_match(value).unwrap_or(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RegexSource;

    #[test]
    fn standard_and_fancy_regexes_are_supported() {
        assert!(RegexSource::new("^a.+z$").expect("regex").is_match("abz"));
        assert!(
            RegexSource::new(r"^(\w+)\s+\1$")
                .expect("backreference regex")
                .is_match("hello hello")
        );
    }

    #[test]
    fn invalid_regexes_are_rejected() {
        assert!(RegexSource::new("(").is_err());
    }
}
