// SPDX-License-Identifier: Apache-2.0

use proptest::prelude::*;
use rm_core::{Headers, RequestMethod};

proptest! {
    #[test]
    fn headers_roundtrip(
        name in "[A-Za-z0-9-]{1,30}",
        value in "[A-Za-z0-9 _./-]{0,50}"
    ) {
        let mut headers = Headers::new();
        headers.append(name.clone(), value.clone());

        let json = serde_json::to_string(&headers).expect("serialisable");
        let parsed: Headers = serde_json::from_str(&json).expect("valid headers");
        prop_assert_eq!(parsed.get_first(&name), Some(value.as_str()));
    }

    #[test]
    fn methods_roundtrip(raw in "[A-Z][A-Z0-9]{0,15}") {
        let method = RequestMethod::parse(raw.clone()).expect("generated method is valid");
        prop_assert_eq!(method.as_str(), raw);
    }

    #[test]
    fn arbitrary_methods_never_panic(raw in ".*") {
        let _ = RequestMethod::parse(raw);
    }
}
