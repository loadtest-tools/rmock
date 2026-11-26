// SPDX-License-Identifier: Apache-2.0

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;

use crate::{
    error::{StoreError, StoreResult},
    stub_mapping::{StubMapping, StubMappingOrMappings},
};

/// Loads stub mappings from a source.
pub trait MappingsSource: Send + Sync {
    /// Loads all mappings.
    fn load(&self) -> StoreResult<Vec<StubMapping>>;
}

/// Saves persistent stub mappings.
pub trait MappingsSaver: Send + Sync {
    /// Saves all mappings that should be persisted.
    fn save(&self, mappings: &[StubMapping]) -> StoreResult<Vec<PathBuf>>;

    /// Removes a persisted mapping by ID.
    fn remove(&self, id: uuid::Uuid) -> StoreResult<()> {
        let _ = id;
        Ok(())
    }
}

/// Recursively loads JSON mappings from a directory.
#[derive(Clone, Debug)]
pub struct JsonFileMappingsSource {
    directory: PathBuf,
}

impl JsonFileMappingsSource {
    /// Creates a source for a mappings directory.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    /// Returns the mappings directory.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

impl MappingsSource for JsonFileMappingsSource {
    fn load(&self) -> StoreResult<Vec<StubMapping>> {
        if !self.directory.exists() {
            return Ok(Vec::new());
        }

        let mut files = Vec::new();
        collect_json_files(&self.directory, &mut files)?;
        files.sort();

        let mut mappings = Vec::new();
        for path in files {
            let content = fs::read_to_string(&path).map_err(|source| StoreError::Io {
                path: path.clone(),
                source,
            })?;
            let value: serde_json::Value =
                serde_json::from_str(&content).map_err(|source| StoreError::Json {
                    path: path.clone(),
                    source,
                })?;
            let parsed =
                StubMappingOrMappings::from_json(&value).map_err(|error| StoreError::Mapping {
                    path: path.clone(),
                    message: error.to_string(),
                })?;
            mappings.extend(parsed.into_mappings());
        }

        Ok(mappings)
    }
}

fn collect_json_files(directory: &Path, output: &mut Vec<PathBuf>) -> StoreResult<()> {
    let entries = fs::read_dir(directory).map_err(|source| StoreError::Io {
        path: directory.to_owned(),
        source,
    })?;

    for entry in entries {
        let entry = entry.map_err(|source| StoreError::Io {
            path: directory.to_owned(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, output)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            output.push(path);
        }
    }

    Ok(())
}

/// Writes persistent mappings as JSON files.
#[derive(Clone, Debug)]
pub struct FileMappingsSaver {
    directory: PathBuf,
    filename_template: Option<String>,
}

impl FileMappingsSaver {
    /// Creates a saver for a mappings directory.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            filename_template: None,
        }
    }

    /// Sets an optional template for mapping file names.
    ///
    /// Supported placeholders are `id`, `name`, `method` and `url`, with or
    /// without triple braces. Any path separator introduced by a placeholder is
    /// replaced so the template cannot escape the mappings directory.
    #[must_use]
    pub fn with_filename_template(mut self, template: Option<String>) -> Self {
        self.filename_template = template;
        self
    }

    /// Returns the mappings directory.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn path_for(&self, mapping: &StubMapping) -> PathBuf {
        let Some(template) = &self.filename_template else {
            return self.directory.join(format!("{}.json", mapping.id));
        };
        let name = sanitize_segment(mapping.name.as_deref().unwrap_or("unnamed"));
        let method = sanitize_segment(
            mapping
                .request
                .method
                .as_ref()
                .map_or("ANY", |method| method.as_str()),
        );
        let url = sanitize_segment(url_for(mapping));
        let id = mapping.id.to_string();
        let mut filename = template.clone();
        for (placeholder, value) in [
            ("id", id.as_str()),
            ("name", name.as_str()),
            ("method", method.as_str()),
            ("url", url.as_str()),
        ] {
            filename = filename.replace(&format!("{{{{{{{placeholder}}}}}}}"), value);
            filename = filename.replace(&format!("{{{{{placeholder}}}}}"), value);
        }
        let filename = sanitize_segment(&filename);
        let filename = if filename.to_ascii_lowercase().ends_with(".json") {
            filename
        } else {
            format!("{filename}.json")
        };
        self.directory.join(filename)
    }
}

fn url_for(mapping: &StubMapping) -> &str {
    match &mapping.request.url {
        Some(rm_matching::UrlPattern::Exact(value)) => value.as_str(),
        Some(rm_matching::UrlPattern::PathExact(value)) => value.as_str(),
        _ => "any",
    }
}

fn sanitize_segment(value: &str) -> String {
    let mut sanitized: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.') {
                character
            } else {
                '-'
            }
        })
        .collect();
    sanitized = sanitized
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        sanitized = "mapping".to_owned();
    }
    sanitized.chars().take(180).collect()
}

impl MappingsSaver for FileMappingsSaver {
    fn save(&self, mappings: &[StubMapping]) -> StoreResult<Vec<PathBuf>> {
        fs::create_dir_all(&self.directory).map_err(|source| StoreError::Io {
            path: self.directory.clone(),
            source,
        })?;

        let mut written = Vec::new();
        for mapping in mappings
            .iter()
            .filter(|mapping| mapping.should_be_persisted())
        {
            let path = self.path_for(mapping);
            write_mapping(&path, mapping)?;
            written.push(path);
        }
        Ok(written)
    }

    fn remove(&self, id: uuid::Uuid) -> StoreResult<()> {
        if self.filename_template.is_none() {
            let path = self.directory.join(format!("{id}.json"));
            return match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(source) => Err(StoreError::Io { path, source }),
            };
        }

        let Ok(entries) = fs::read_dir(&self.directory) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let Ok(contents) = fs::read(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&contents) else {
                continue;
            };
            if value.get("id").and_then(serde_json::Value::as_str) == Some(id.to_string().as_str())
            {
                fs::remove_file(&path).map_err(|source| StoreError::Io { path, source })?;
            }
        }
        Ok(())
    }
}

fn write_mapping(path: &Path, mapping: &StubMapping) -> StoreResult<()> {
    let data =
        serde_json::to_vec_pretty(&mapping.to_json()).map_err(|error| StoreError::Mapping {
            path: path.to_owned(),
            message: error.to_string(),
        })?;

    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary = NamedTempFile::new_in(directory).map_err(|source| StoreError::Io {
        path: path.to_owned(),
        source,
    })?;
    temporary
        .write_all(&data)
        .map_err(|source| StoreError::Io {
            path: path.to_owned(),
            source,
        })?;
    temporary.flush().map_err(|source| StoreError::Io {
        path: path.to_owned(),
        source,
    })?;

    if path.exists() {
        fs::remove_file(path).map_err(|source| StoreError::Io {
            path: path.to_owned(),
            source,
        })?;
    }
    temporary.persist(path).map_err(|error| StoreError::Io {
        path: path.to_owned(),
        source: error.error,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{FileMappingsSaver, JsonFileMappingsSource, MappingsSaver, MappingsSource};
    use crate::stub_mapping::StubMapping;

    fn mapping(path: &str, persistent: bool) -> StubMapping {
        StubMapping::from_json(&json!({
            "persistent": persistent,
            "request": { "urlPath": path },
            "response": { "status": 200 }
        }))
        .expect("mapping")
    }

    #[test]
    fn saves_only_persistent_mappings_and_loads_them() {
        let dir = tempfile::tempdir().expect("temp dir");
        let saver = FileMappingsSaver::new(dir.path());
        let written = saver
            .save(&[mapping("/a", true), mapping("/b", false)])
            .expect("save");
        assert_eq!(written.len(), 1);

        let source = JsonFileMappingsSource::new(dir.path());
        let loaded = source.load().expect("load");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].request.to_json()["urlPath"], "/a");
    }

    #[test]
    fn loads_collection_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("collection.json"),
            r#"{"mappings":[{"request":{"urlPath":"/a"},"response":{"status":200}}]}"#,
        )
        .expect("write");

        let source = JsonFileMappingsSource::new(dir.path());
        assert_eq!(source.load().expect("load").len(), 1);
    }

    #[test]
    fn missing_directory_is_empty() {
        let source = JsonFileMappingsSource::new("does-not-exist");
        assert!(source.load().expect("load").is_empty());
    }

    #[test]
    fn filename_template_is_sanitized_and_removable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let saver = FileMappingsSaver::new(dir.path())
            .with_filename_template(Some("../{{{method}}}-{{{url}}}-{{{id}}}".to_owned()));
        let mapping = mapping("/escape", true);
        let id = mapping.id;
        let written = saver.save(&[mapping]).expect("save");
        assert_eq!(written.len(), 1);
        let path = &written[0];
        assert_eq!(path.parent().expect("parent"), dir.path());
        assert!(path.to_string_lossy().ends_with(".json"));
        saver.remove(id).expect("remove");
        assert!(
            JsonFileMappingsSource::new(dir.path())
                .load()
                .expect("load")
                .is_empty()
        );
    }
}
