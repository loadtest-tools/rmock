// SPDX-License-Identifier: Apache-2.0

use rm_core::{PathParams, Request};

use crate::{match_result::MatchResult, request_pattern::RequestPattern};

/// Default stub priority.
pub const DEFAULT_PRIORITY: i32 = 5;

/// A candidate stub/pattern pair.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a, T> {
    /// Caller-owned value, usually a stub mapping.
    pub value: &'a T,
    /// Request pattern.
    pub pattern: &'a RequestPattern,
    /// Lower values are more important.
    pub priority: i32,
    /// Higher insertion indexes are considered first.
    pub insertion_index: i64,
    /// Scenario gate calculated by the caller.
    pub allowed: bool,
}

/// A candidate that did not match exactly.
#[derive(Clone, Debug)]
pub struct NearMiss<'a, T> {
    /// Caller-owned value.
    pub value: &'a T,
    /// Match result.
    pub result: MatchResult,
    /// Path parameters extracted while matching.
    pub path_params: PathParams,
}

/// Result of best-match selection.
#[derive(Clone, Debug)]
pub struct Selection<'a, T> {
    /// The selected candidate, when an exact match exists.
    pub matched: Option<&'a T>,
    /// Path parameters for the selected candidate.
    pub path_params: PathParams,
    /// Up to three closest non-exact candidates, sorted by distance.
    pub near_misses: Vec<NearMiss<'a, T>>,
}

/// Selects the highest-priority exact match and collects near misses.
///
/// Scenario state is intentionally not evaluated here; callers set
/// [`Candidate::allowed`] using a point-in-time scenario snapshot.
pub fn select_best<'a, T>(
    request: &Request,
    candidates: impl IntoIterator<Item = Candidate<'a, T>>,
) -> Selection<'a, T> {
    select_best_with(request, candidates, None)
}

/// Selects the highest-priority exact match, resolving custom matchers through
/// the supplied registry.
pub fn select_best_with<'a, T>(
    request: &Request,
    candidates: impl IntoIterator<Item = Candidate<'a, T>>,
    custom_matchers: Option<&dyn crate::custom::CustomMatcherRegistry>,
) -> Selection<'a, T> {
    let mut candidates: Vec<Candidate<'a, T>> = candidates.into_iter().collect();
    candidates.sort_by(|left, right| {
        left.priority
            .cmp(&right.priority)
            .then_with(|| right.insertion_index.cmp(&left.insertion_index))
    });

    let mut near_misses = Vec::new();
    for candidate in candidates {
        if !candidate.allowed {
            continue;
        }
        let outcome = candidate
            .pattern
            .match_request_with(request, custom_matchers);
        if outcome.is_exact() {
            return Selection {
                matched: Some(candidate.value),
                path_params: outcome.path_params,
                near_misses,
            };
        }
        near_misses.push(NearMiss {
            value: candidate.value,
            result: outcome.result,
            path_params: outcome.path_params,
        });
    }

    near_misses.sort_by(|left, right| left.result.distance.total_cmp(&right.result.distance));
    near_misses.truncate(3);

    Selection {
        matched: None,
        path_params: PathParams::new(),
        near_misses,
    }
}

#[cfg(test)]
mod tests {
    use rm_core::{Request, RequestMethod, url::PathAndQuery};

    use super::{Candidate, select_best};
    use crate::request_pattern::RequestPattern;

    fn request(path: &str) -> Request {
        Request::new(
            RequestMethod::get(),
            PathAndQuery::parse(path).expect("path"),
        )
    }

    fn pattern(path: &str) -> RequestPattern {
        RequestPattern {
            url: Some(crate::request_pattern::UrlPattern::PathExact(
                path.to_owned(),
            )),
            ..RequestPattern::default()
        }
    }

    #[test]
    fn priority_and_insertion_order_are_used() {
        let request = request("/hello");
        let low = pattern("/hello");
        let high = pattern("/hello");
        let candidates = vec![
            Candidate {
                value: &"low",
                pattern: &low,
                priority: 5,
                insertion_index: 1,
                allowed: true,
            },
            Candidate {
                value: &"high",
                pattern: &high,
                priority: 1,
                insertion_index: 2,
                allowed: true,
            },
        ];
        let selection = select_best(&request, candidates);
        assert_eq!(selection.matched, Some(&"high"));
    }

    #[test]
    fn collects_near_misses() {
        let request = request("/hello");
        let pattern = pattern("/goodbye");
        let selection = select_best(
            &request,
            vec![Candidate {
                value: &"only",
                pattern: &pattern,
                priority: 5,
                insertion_index: 1,
                allowed: true,
            }],
        );
        assert!(selection.matched.is_none());
        assert_eq!(selection.near_misses.len(), 1);
        assert_eq!(selection.near_misses[0].value, &"only");
    }
}
