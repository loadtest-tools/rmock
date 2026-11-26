// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// HTML documentation index served by `GET /__admin/docs`.
pub const DOC_INDEX_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <title>Rmock Documentation Index</title>
</head>
<body>
    <a href="/__admin/docs/swagger" title="OpenAPI 3.0 spec">OpenAPI 3.0 spec</a><br />
    <a href="/__admin/swagger-ui" title="Swagger UI">Swagger UI</a><br />
</body>
</html>
"#;

/// Builds an OpenAPI 3.0 document from the admin route table.
pub fn build_spec(version: &str, endpoints: &[(String, String)]) -> Value {
    let mut paths: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (method, template) in endpoints {
        let path = openapi_path(template);
        let operation = json!({
            "operationId": format!(
                "{}{}",
                method.to_ascii_lowercase(),
                path.replace(['/', '{', '}', '*'], "_")
            ),
            "responses": {
                "200": { "description": "Success" },
                "default": { "description": "Rmock error response" }
            }
        });
        paths
            .entry(path)
            .or_default()
            .insert(method.to_ascii_lowercase(), operation);
    }

    let paths = paths
        .into_iter()
        .map(|(path, operations)| (path, Value::Object(operations)))
        .collect::<Map<String, Value>>();

    json!({
        "openapi": "3.0.0",
        "info": {
            "title": "Rmock admin API",
            "description": "Admin API exposed by the Rmock Rust port.",
            "version": version
        },
        "servers": [{ "url": "/__admin" }],
        "paths": paths,
        "components": {
            "schemas": {
                "Errors": {
                    "type": "object",
                    "required": ["errors"],
                    "properties": {
                        "errors": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["code"],
                                "properties": {
                                    "code": { "type": "integer" },
                                    "source": {
                                        "type": "object",
                                        "properties": { "pointer": { "type": "string" } }
                                    },
                                    "title": { "type": "string" },
                                    "detail": { "type": "string" }
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn openapi_path(template: &str) -> String {
    let template = if template.is_empty() { "/" } else { template };
    template.replace("/**", "/{path}")
}

#[cfg(test)]
mod tests {
    use super::{build_spec, openapi_path};

    #[test]
    fn wildcard_paths_become_named_parameters() {
        assert_eq!(openapi_path("/files/**"), "/files/{path}");
        assert_eq!(openapi_path(""), "/");
    }

    #[test]
    fn spec_groups_methods_by_path() {
        let spec = build_spec(
            env!("CARGO_PKG_VERSION"),
            &[
                ("GET".to_owned(), "/mappings".to_owned()),
                ("POST".to_owned(), "/mappings".to_owned()),
                ("GET".to_owned(), "/files/**".to_owned()),
            ],
        );
        assert_eq!(spec["openapi"], "3.0.0");
        assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(
            spec["paths"]["/mappings"]["get"]["responses"]["200"]["description"],
            "Success"
        );
        assert!(spec["paths"]["/mappings"]["post"].is_object());
        assert!(spec["paths"]["/files/{path}"]["get"].is_object());
    }
}
