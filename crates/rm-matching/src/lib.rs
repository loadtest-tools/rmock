// SPDX-License-Identifier: Apache-2.0

//! Request patterns, matchers and best-match selection.

mod custom;
mod datetime;
mod json_equal;
mod match_result;
mod multipart;
mod pattern;
mod regex;
mod request_pattern;
mod selection;
mod xml;

pub use custom::{CustomMatcher, CustomMatcherRegistry};
pub use datetime::{
    DateTimeKind, DateTimeOptions, DateTimeTruncation, DateTimeUnit, match_datetime,
};
pub use json_equal::json_equal;
pub use match_result::{DiffDescription, MatchResult, WeightedMatchResult, aggregate_weighted};
pub use multipart::parse_multipart;
pub use pattern::{
    BasicCredentials, CustomMatcherDefinition, MultiValuePattern, MultipartMatchingType,
    MultipartPattern, PatternError, StringValuePattern, multipart_parts,
};
pub use regex::RegexSource;
pub use request_pattern::{RequestMatch, RequestPattern, UrlPattern};
pub use selection::{
    Candidate, DEFAULT_PRIORITY, NearMiss, Selection, select_best, select_best_with,
};
pub use xml::{XPathValue, XmlOptions, evaluate_xpath, xml_equal};

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-matching";
