// SPDX-License-Identifier: Apache-2.0

use std::collections::{HashMap, VecDeque};

use handlebars::Template;

/// Element of a response definition being templated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateElement {
    /// Inline response body.
    InlineBody,
    /// Response body file path.
    FileBody,
    /// Response header value.
    Header,
    /// Proxy base URL.
    ProxyUrl,
}

impl TemplateElement {
    fn as_str(self) -> &'static str {
        match self {
            Self::InlineBody => "inlineBody",
            Self::FileBody => "fileBody",
            Self::Header => "header",
            Self::ProxyUrl => "proxyUrl",
        }
    }
}

/// Java `HttpTemplateCacheKey`-compatible cache key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateCacheKey {
    /// Response definition signature.
    pub definition: String,
    /// Element kind.
    pub element: TemplateElement,
    /// Header or file name.
    pub name: String,
    /// Header value index.
    pub index: Option<usize>,
    /// Template content hash.
    pub content: String,
}

impl TemplateCacheKey {
    /// Creates an inline body key.
    pub fn inline_body(definition: &str, content: &str) -> Self {
        Self {
            definition: definition.to_owned(),
            element: TemplateElement::InlineBody,
            name: "[inlineBody]".to_owned(),
            index: None,
            content: content.to_owned(),
        }
    }

    /// Creates a file body key.
    pub fn file_body(definition: &str, path: &str, content: &str) -> Self {
        Self {
            definition: definition.to_owned(),
            element: TemplateElement::FileBody,
            name: path.to_owned(),
            index: None,
            content: content.to_owned(),
        }
    }

    /// Creates a header value key.
    pub fn header(definition: &str, name: &str, index: usize, content: &str) -> Self {
        Self {
            definition: definition.to_owned(),
            element: TemplateElement::Header,
            name: name.to_owned(),
            index: Some(index),
            content: content.to_owned(),
        }
    }

    /// Creates a proxy URL key.
    pub fn proxy_url(definition: &str, content: &str) -> Self {
        Self {
            definition: definition.to_owned(),
            element: TemplateElement::ProxyUrl,
            name: "[proxyUrl]".to_owned(),
            index: None,
            content: content.to_owned(),
        }
    }

    fn id(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            self.definition,
            self.element.as_str(),
            self.name,
            self.index
                .map_or_else(|| "-".to_owned(), |index| index.to_string()),
            self.content
        )
    }
}

#[derive(Debug)]
struct Entry {
    template: Template,
}

/// Bounded LRU cache for compiled templates.
#[derive(Debug)]
pub struct TemplateCache {
    max_entries: Option<u64>,
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
}

impl TemplateCache {
    /// Creates a cache. `None` is unbounded; `Some(0)` disables caching.
    pub fn new(max_entries: Option<u64>) -> Self {
        Self {
            max_entries,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Returns the number of cached templates.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true when no templates are cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    /// Returns a cached template when present and marks it as recently used.
    pub fn get(&mut self, key: &TemplateCacheKey) -> Option<Template> {
        let id = key.id();
        let template = self.entries.get(&id)?.template.clone();
        if let Some(position) = self.order.iter().position(|candidate| candidate == &id) {
            self.order.remove(position);
        }
        self.order.push_back(id);
        Some(template)
    }

    /// Inserts a compiled template.
    pub fn insert(&mut self, key: &TemplateCacheKey, template: Template) {
        let Some(max_entries) = self.max_entries else {
            let id = key.id();
            self.entries.insert(id.clone(), Entry { template });
            self.order.push_back(id);
            return;
        };
        if max_entries == 0 {
            return;
        }
        let id = key.id();
        if self.entries.contains_key(&id)
            && let Some(position) = self.order.iter().position(|candidate| candidate == &id)
        {
            self.order.remove(position);
        }
        self.entries.insert(id.clone(), Entry { template });
        self.order.push_back(id);
        while self.entries.len() > max_entries as usize {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    /// Returns the configured maximum.
    pub fn max_entries(&self) -> Option<u64> {
        self.max_entries
    }
}
