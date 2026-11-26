// SPDX-License-Identifier: Apache-2.0

use proptest::prelude::*;
use rm_url::{Path, Query};

proptest! {
    #[test]
    fn path_roundtrips(segment in "[A-Za-z0-9._~-]{0,40}") {
        let raw = format!("/{segment}");
        let path = Path::parse(&raw).expect("generated path is valid");
        prop_assert_eq!(path.as_str(), raw);
    }

    #[test]
    fn query_roundtrips(
        key in "[A-Za-z0-9._~-]{1,30}",
        value in "[A-Za-z0-9._~-]{0,30}"
    ) {
        let raw = format!("{key}={value}");
        let query = Query::parse(&raw).expect("generated query is valid");
        prop_assert_eq!(query.as_str(), raw);
        let first = query.get_first(&key);
        prop_assert_eq!(first.as_deref(), Some(value.as_str()));
    }

    #[test]
    fn invalid_paths_never_panic(raw in ".*") {
        let _ = Path::parse(raw);
    }
}
