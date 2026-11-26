// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;

use regex::escape;
use roxmltree::{Document, Node};

/// Options for XML equality matching.
#[derive(Clone, Debug)]
pub struct XmlOptions {
    /// Enable placeholder matching in text and attribute values.
    pub enable_placeholders: bool,
    /// Placeholder opening delimiter.
    pub placeholder_opening: String,
    /// Placeholder closing delimiter.
    pub placeholder_closing: String,
    /// XMLUnit-style comparisons to skip.
    pub exempted_comparisons: Vec<String>,
    /// Ignore the order of sibling elements with the same name.
    pub ignore_order_of_same_node: bool,
}

impl Default for XmlOptions {
    fn default() -> Self {
        Self {
            enable_placeholders: false,
            placeholder_opening: "${".to_owned(),
            placeholder_closing: "}".to_owned(),
            exempted_comparisons: Vec::new(),
            ignore_order_of_same_node: false,
        }
    }
}

impl XmlOptions {
    fn exempt(&self, name: &str) -> bool {
        self.exempted_comparisons
            .iter()
            .any(|value| value.eq_ignore_ascii_case(name))
    }
}

/// Compares two XML documents.
pub fn xml_equal(expected: &str, actual: &str, options: &XmlOptions) -> bool {
    let Ok(expected_doc) = Document::parse(expected) else {
        return false;
    };
    let Ok(actual_doc) = Document::parse(actual) else {
        return false;
    };

    compare_nodes(
        expected_doc.root_element(),
        actual_doc.root_element(),
        options,
    )
}

fn compare_nodes(expected: Node<'_, '_>, actual: Node<'_, '_>, options: &XmlOptions) -> bool {
    if !options.exempt("ELEMENT_TAG_NAME") && expected.tag_name().name() != actual.tag_name().name()
    {
        return false;
    }
    if !options.exempt("NAMESPACE_URI")
        && expected.tag_name().namespace() != actual.tag_name().namespace()
    {
        return false;
    }

    if !compare_attributes(expected, actual, options) {
        return false;
    }

    if !options.exempt("TEXT_VALUE") {
        let expected_text = direct_text(expected);
        let actual_text = direct_text(actual);
        if !text_matches(&expected_text, &actual_text, options) {
            return false;
        }
    }

    if options.exempt("CHILD_NODE_LIST") {
        return true;
    }

    let expected_children = element_children(expected);
    let actual_children = element_children(actual);
    if expected_children.len() != actual_children.len() {
        return false;
    }

    if options.ignore_order_of_same_node {
        let mut used = vec![false; actual_children.len()];
        for expected_child in expected_children {
            let name = expected_child.tag_name().name();
            let Some(index) = actual_children
                .iter()
                .enumerate()
                .find_map(|(index, candidate)| {
                    (!used[index]
                        && candidate.tag_name().name() == name
                        && compare_nodes(expected_child, *candidate, options))
                    .then_some(index)
                })
            else {
                return false;
            };
            used[index] = true;
        }
        true
    } else {
        expected_children
            .into_iter()
            .zip(actual_children)
            .all(|(expected, actual)| compare_nodes(expected, actual, options))
    }
}

fn compare_attributes(expected: Node<'_, '_>, actual: Node<'_, '_>, options: &XmlOptions) -> bool {
    if options.exempt("ATTR_NAME") || options.exempt("ATTR_VALUE") {
        return true;
    }

    let expected_attributes = attributes(expected);
    let actual_attributes = attributes(actual);
    if expected_attributes.len() != actual_attributes.len() {
        return false;
    }

    expected_attributes.iter().all(|(name, value)| {
        actual_attributes
            .get(name)
            .is_some_and(|actual| text_matches(value, actual, options))
    })
}

fn attributes(node: Node<'_, '_>) -> BTreeMap<String, String> {
    node.attributes()
        .map(|attribute| {
            (
                format!(
                    "{}:{}",
                    attribute.namespace().unwrap_or_default(),
                    attribute.name()
                ),
                attribute.value().to_owned(),
            )
        })
        .collect()
}

fn direct_text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(|child| child.is_text())
        .filter_map(|child| child.text())
        .collect::<Vec<_>>()
        .join("")
        .trim()
        .to_owned()
}

fn element_children<'a, 'input>(node: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    node.children().filter(Node::is_element).collect()
}

fn text_matches(expected: &str, actual: &str, options: &XmlOptions) -> bool {
    if !options.enable_placeholders || options.placeholder_opening.is_empty() {
        return expected == actual;
    }

    let mut pattern = String::from("^");
    let mut remaining = expected;
    let mut replaced = false;
    while let Some(start) = remaining.find(&options.placeholder_opening) {
        pattern.push_str(&escape(&remaining[..start]));
        let after_open = &remaining[start + options.placeholder_opening.len()..];
        let Some(end) = after_open.find(&options.placeholder_closing) else {
            pattern.push_str(&escape(remaining));
            remaining = "";
            break;
        };
        pattern.push_str(".*");
        replaced = true;
        remaining = &after_open[end + options.placeholder_closing.len()..];
    }
    pattern.push_str(&escape(remaining));
    pattern.push('$');

    if !replaced {
        return expected == actual;
    }

    regex::Regex::new(&pattern).is_ok_and(|regex| regex.is_match(actual))
}

/// Result of evaluating an XPath expression.
#[derive(Clone, Debug, PartialEq)]
pub enum XPathValue {
    /// String values of the selected nodes.
    Nodeset(Vec<String>),
    /// Boolean result.
    Boolean(bool),
    /// Numeric result.
    Number(f64),
    /// String result.
    String(String),
}

impl XPathValue {
    /// Returns a string suitable for nested pattern matching.
    pub fn as_match_string(&self) -> Option<String> {
        match self {
            Self::Nodeset(values) => values.first().cloned(),
            Self::Boolean(value) => Some(value.to_string()),
            Self::Number(value) => Some(value.to_string()),
            Self::String(value) => Some(value.clone()),
        }
    }

    /// Returns true when the result is non-empty/truthy.
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Nodeset(values) => !values.is_empty(),
            Self::Boolean(value) => *value,
            Self::Number(value) => *value != 0.0,
            Self::String(value) => !value.is_empty(),
        }
    }
}

/// Evaluates an XPath expression against an XML document.
pub fn evaluate_xpath(
    xml: &str,
    expression: &str,
    namespaces: &BTreeMap<String, String>,
) -> Option<XPathValue> {
    let package = sxd_document::parser::parse(xml).ok()?;
    let document = package.as_document();
    let factory = sxd_xpath::Factory::new();
    let xpath = factory.build(expression).ok()??;
    let mut context = sxd_xpath::Context::new();
    for (prefix, uri) in namespaces {
        context.set_namespace(prefix, uri);
    }
    let value = xpath.evaluate(&context, document.root()).ok()?;

    match value {
        sxd_xpath::Value::Nodeset(nodeset) => Some(XPathValue::Nodeset(
            nodeset.iter().map(|node| node.string_value()).collect(),
        )),
        sxd_xpath::Value::Boolean(value) => Some(XPathValue::Boolean(value)),
        sxd_xpath::Value::Number(value) => Some(XPathValue::Number(value)),
        sxd_xpath::Value::String(value) => Some(XPathValue::String(value)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{XmlOptions, evaluate_xpath, xml_equal};

    #[test]
    fn compares_xml_ignoring_attribute_order_and_whitespace() {
        let expected = r#"<root a="1" b="2"><child>hello</child></root>"#;
        let actual = r#"
            <root b="2" a="1">
                <child>hello</child>
            </root>
        "#;
        assert!(xml_equal(expected, actual, &XmlOptions::default()));
    }

    #[test]
    fn supports_placeholders() {
        let options = XmlOptions {
            enable_placeholders: true,
            ..XmlOptions::default()
        };
        assert!(xml_equal(
            "<root><id>${anything}</id></root>",
            "<root><id>123</id></root>",
            &options
        ));
    }

    #[test]
    fn evaluates_xpath_with_namespaces() {
        let xml = r#"<root xmlns:x="urn:test"><x:value>42</x:value></root>"#;
        let mut namespaces = BTreeMap::new();
        namespaces.insert("x".to_owned(), "urn:test".to_owned());
        let value = evaluate_xpath(xml, "//x:value/text()", &namespaces).expect("xpath");
        assert_eq!(value.as_match_string().as_deref(), Some("42"));
    }
}
