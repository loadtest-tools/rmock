// SPDX-License-Identifier: Apache-2.0

//! Rmock and standard Handlebars helpers.

mod conditionals;
mod dates;
mod json;
mod random;
mod strings;
mod system;
mod util;
mod xml;

use std::sync::Arc;

use handlebars::Handlebars;
use regex::Regex;

pub use util::HelperRuntime;

pub use conditionals::{AndHelper, Comparison, ComparisonHelper, NotHelper, OrHelper};
pub use dates::{DateFormatHelper, DateHelper, NowHelper, ParseDateHelper, TruncateDateHelper};
pub use json::{
    JsonArrayAddHelper, JsonMergeHelper, JsonPathHelper, JsonRemoveHelper, JsonSortHelper,
};
pub use random::{HostnameHelper, RandomDecimalHelper, RandomIntHelper, RandomValueHelper};
pub use strings::{
    AbbreviateHelper, ArrayAddHelper, ArrayHelper, ArrayJoinHelper, ArrayRemoveHelper,
    AssignHelper, Base64Helper, CaseHelper, CenterHelper, ConcatHelper, ContainsHelper, CutHelper,
    DefaultIfEmptyHelper, FnValueHelper, FormDataHelper, FormatJsonHelper, JoinHelper,
    LengthHelper, MatchesHelper, MathsHelper, NumberFormatHelper, NumberOpHelper, ParseJsonHelper,
    PickRandomHelper, RangeHelper, RegexExtractHelper, ReplaceHelper, SizeHelper, SplitHelper,
    StringFormatHelper, StringOperation, SubstringHelper, ToJsonHelper, TrimHelper,
    UrlEncodeHelper, ValHelper, WordWrapHelper, YesNoHelper,
};
pub use system::SystemValueHelper;
pub use xml::{FormatXmlHelper, SoapXPathHelper, XPathHelper};

struct IndexHelper;

impl handlebars::HelperDef for IndexHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &handlebars::Helper<'rc>,
        _: &'reg Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<handlebars::ScopedJson<'rc>, handlebars::RenderError> {
        let value = h
            .param(0)
            .map(handlebars::PathAndJson::value)
            .unwrap_or(&serde_json::Value::Null);
        let index = h
            .param(1)
            .map(handlebars::PathAndJson::value)
            .and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_str().and_then(|text| text.parse::<i64>().ok()))
            })
            .unwrap_or(0);
        let result = match value {
            serde_json::Value::Array(values) => {
                let index = if index < 0 {
                    values.len() as i64 + index
                } else {
                    index
                };
                if index >= 0 {
                    values
                        .get(index as usize)
                        .cloned()
                        .unwrap_or(serde_json::Value::Null)
                } else {
                    serde_json::Value::Null
                }
            }
            serde_json::Value::String(text) => {
                if index == 0 || index == -1 {
                    serde_json::Value::String(text.clone())
                } else {
                    serde_json::Value::Null
                }
            }
            other => other.clone(),
        };
        Ok(handlebars::ScopedJson::Derived(result))
    }
}

/// Builds the case-insensitive system key authorizer.
pub fn system_key_patterns(patterns: &[String]) -> Result<Vec<Regex>, String> {
    let patterns: Vec<String> = if patterns.is_empty() {
        vec!["rmock.*".to_owned()]
    } else {
        patterns.to_vec()
    };
    patterns
        .iter()
        .map(|pattern| {
            Regex::new(&format!("(?i:{pattern})"))
                .map_err(|error| format!("invalid permitted system key regex '{pattern}': {error}"))
        })
        .collect()
}

/// Registers every helper supported by the templating engine.
pub fn register_helpers(
    handlebars: &mut Handlebars<'static>,
    runtime: &HelperRuntime,
) -> Result<(), String> {
    // Rmock helpers.
    handlebars.register_helper("xPath", Box::new(XPathHelper));
    handlebars.register_helper("soapXPath", Box::new(SoapXPathHelper));
    handlebars.register_helper("jsonPath", Box::new(JsonPathHelper));
    handlebars.register_helper(
        "randomValue",
        Box::new(RandomValueHelper {
            rng: Arc::clone(&runtime.rng),
        }),
    );
    handlebars.register_helper("hostname", Box::new(HostnameHelper));
    handlebars.register_helper(
        "now",
        Box::new(NowHelper {
            clock: Arc::clone(&runtime.clock),
        }),
    );
    handlebars.register_helper(
        "date",
        Box::new(DateHelper {
            clock: Arc::clone(&runtime.clock),
        }),
    );
    handlebars.register_helper("parseDate", Box::new(ParseDateHelper));
    handlebars.register_helper("truncateDate", Box::new(TruncateDateHelper));
    handlebars.register_helper("trim", Box::new(TrimHelper));
    handlebars.register_helper("base64", Box::new(Base64Helper));
    handlebars.register_helper("urlEncode", Box::new(UrlEncodeHelper));
    handlebars.register_helper("formData", Box::new(FormDataHelper));
    handlebars.register_helper("regexExtract", Box::new(RegexExtractHelper));
    handlebars.register_helper("size", Box::new(SizeHelper));
    handlebars.register_helper(
        "pickRandom",
        Box::new(PickRandomHelper {
            rng: Arc::clone(&runtime.rng),
        }),
    );
    handlebars.register_helper(
        "randomInt",
        Box::new(RandomIntHelper {
            rng: Arc::clone(&runtime.rng),
        }),
    );
    handlebars.register_helper(
        "randomDecimal",
        Box::new(RandomDecimalHelper {
            rng: Arc::clone(&runtime.rng),
        }),
    );
    handlebars.register_helper("range", Box::new(RangeHelper));
    handlebars.register_helper("array", Box::new(ArrayHelper));
    handlebars.register_helper("arrayAdd", Box::new(ArrayAddHelper));
    handlebars.register_helper("arrayRemove", Box::new(ArrayRemoveHelper));
    handlebars.register_helper("parseJson", Box::new(ParseJsonHelper));
    handlebars.register_helper("matches", Box::new(MatchesHelper));
    handlebars.register_helper("contains", Box::new(ContainsHelper));
    handlebars.register_helper("math", Box::new(MathsHelper));
    handlebars.register_helper("val", Box::new(ValHelper));
    handlebars.register_helper("assign", Box::new(AssignHelper));
    handlebars.register_helper("arrayJoin", Box::new(ArrayJoinHelper));
    handlebars.register_helper("formatJson", Box::new(FormatJsonHelper));
    handlebars.register_helper("formatXml", Box::new(FormatXmlHelper));
    handlebars.register_helper("toJson", Box::new(ToJsonHelper));
    handlebars.register_helper("jsonMerge", Box::new(JsonMergeHelper));
    handlebars.register_helper("jsonRemove", Box::new(JsonRemoveHelper));
    handlebars.register_helper("jsonArrayAdd", Box::new(JsonArrayAddHelper));
    handlebars.register_helper("jsonSort", Box::new(JsonSortHelper));
    handlebars.register_helper(
        "systemValue",
        Box::new(SystemValueHelper {
            patterns: Arc::clone(&runtime.system_keys),
        }),
    );

    handlebars.register_helper("wmIndex", Box::new(IndexHelper));

    // Standard Handlebars.java string helpers.
    handlebars.register_helper("lower", Box::new(CaseHelper(StringOperation::Lower)));
    handlebars.register_helper("upper", Box::new(CaseHelper(StringOperation::Upper)));
    handlebars.register_helper("lowercase", Box::new(CaseHelper(StringOperation::Lower)));
    handlebars.register_helper("uppercase", Box::new(CaseHelper(StringOperation::Upper)));
    handlebars.register_helper(
        "capitalize",
        Box::new(CaseHelper(StringOperation::Capitalize)),
    );
    handlebars.register_helper("slugify", Box::new(CaseHelper(StringOperation::Slugify)));
    handlebars.register_helper(
        "stripTags",
        Box::new(CaseHelper(StringOperation::StripTags)),
    );
    handlebars.register_helper("yesno", Box::new(YesNoHelper));
    handlebars.register_helper("replace", Box::new(ReplaceHelper));
    handlebars.register_helper("substring", Box::new(SubstringHelper));
    handlebars.register_helper("concat", Box::new(ConcatHelper));
    handlebars.register_helper("split", Box::new(SplitHelper));
    handlebars.register_helper("length", Box::new(LengthHelper));
    handlebars.register_helper("join", Box::new(JoinHelper));
    handlebars.register_helper("abbreviate", Box::new(AbbreviateHelper));
    handlebars.register_helper("cut", Box::new(CutHelper));
    handlebars.register_helper("center", Box::new(CenterHelper));
    handlebars.register_helper("stringFormat", Box::new(StringFormatHelper));
    handlebars.register_helper("wordWrap", Box::new(WordWrapHelper));
    handlebars.register_helper("defaultIfEmpty", Box::new(DefaultIfEmptyHelper));
    handlebars.register_helper("numberFormat", Box::new(NumberFormatHelper));
    handlebars.register_helper("dateFormat", Box::new(DateFormatHelper));

    // Number helpers.
    for name in [
        "add", "subtract", "multiply", "divide", "mod", "abs", "ceil", "floor", "round", "isEven",
        "isOdd",
    ] {
        handlebars.register_helper(name, Box::new(NumberOpHelper(name)));
    }

    // Conditional helpers. `ne` is provided by Handlebars; `neq` matches
    // Handlebars.java.
    handlebars.register_helper("eq", Box::new(ComparisonHelper(Comparison::Equal)));
    handlebars.register_helper("ne", Box::new(ComparisonHelper(Comparison::NotEqual)));
    handlebars.register_helper("neq", Box::new(ComparisonHelper(Comparison::NotEqual)));
    handlebars.register_helper("gt", Box::new(ComparisonHelper(Comparison::Greater)));
    handlebars.register_helper(
        "gte",
        Box::new(ComparisonHelper(Comparison::GreaterOrEqual)),
    );
    handlebars.register_helper("lt", Box::new(ComparisonHelper(Comparison::Less)));
    handlebars.register_helper("lte", Box::new(ComparisonHelper(Comparison::LessOrEqual)));
    handlebars.register_helper("and", Box::new(AndHelper));
    handlebars.register_helper("or", Box::new(OrHelper));
    handlebars.register_helper("not", Box::new(NotHelper));

    Ok(())
}
