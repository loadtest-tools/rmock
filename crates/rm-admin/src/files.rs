// SPDX-License-Identifier: Apache-2.0

use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use percent_encoding::percent_decode_str;

/// Errors produced by the admin files API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileStoreError {
    /// The supplied path is not permitted.
    Forbidden(String),
    /// The file does not exist.
    NotFound,
    /// A filesystem operation failed.
    Io(String),
}

/// Filesystem-backed store for `__files` served through `/__admin/files`.
#[derive(Clone, Debug)]
pub struct FileStore {
    root: Arc<PathBuf>,
}

impl FileStore {
    /// Creates a store rooted at the supplied directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: Arc::new(root.into()),
        }
    }

    /// Returns the root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Lists all files recursively as relative, forward-slash paths.
    pub fn list(&self) -> Result<Vec<String>, FileStoreError> {
        let root = self.root.as_path();
        if !root.exists() {
            return Ok(Vec::new());
        }
        let root = root.canonicalize().map_err(io_error)?;
        let mut files = Vec::new();
        collect_files(&root, &root, &mut files)?;
        files.sort();
        Ok(files)
    }

    /// Reads a file.
    pub fn read(&self, raw_path: &str) -> Result<Vec<u8>, FileStoreError> {
        let relative = safe_relative(raw_path)?;
        let root = self.canonical_root()?;
        let candidate = root.join(&relative);
        let resolved = match candidate.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(FileStoreError::NotFound);
            }
            Err(error) => return Err(io_error(error)),
        };
        if !resolved.starts_with(&root) {
            return Err(FileStoreError::Forbidden(raw_path.to_owned()));
        }
        std::fs::read(&resolved).map_err(io_error)
    }

    /// Writes a file, creating parent directories as required.
    pub fn write(&self, raw_path: &str, bytes: &[u8]) -> Result<(), FileStoreError> {
        let relative = safe_relative(raw_path)?;
        let root = self.canonical_root()?;
        let candidate = root.join(&relative);
        if let Some(parent) = candidate.parent() {
            std::fs::create_dir_all(parent).map_err(io_error)?;
            let resolved_parent = parent.canonicalize().map_err(io_error)?;
            if !resolved_parent.starts_with(&root) {
                return Err(FileStoreError::Forbidden(raw_path.to_owned()));
            }
        }
        if let Ok(existing) = candidate.canonicalize()
            && !existing.starts_with(&root)
        {
            return Err(FileStoreError::Forbidden(raw_path.to_owned()));
        }
        std::fs::write(&candidate, bytes).map_err(io_error)
    }

    /// Deletes a file. Missing files are ignored, matching Java.
    pub fn delete(&self, raw_path: &str) -> Result<(), FileStoreError> {
        let relative = safe_relative(raw_path)?;
        let root = self.canonical_root()?;
        let candidate = root.join(&relative);
        if let Ok(existing) = candidate.canonicalize() {
            if !existing.starts_with(&root) {
                return Err(FileStoreError::Forbidden(raw_path.to_owned()));
            }
            if existing.is_dir() {
                return Err(FileStoreError::Forbidden(raw_path.to_owned()));
            }
            std::fs::remove_file(&existing).map_err(io_error)?;
        }
        Ok(())
    }

    fn canonical_root(&self) -> Result<PathBuf, FileStoreError> {
        match self.root.canonicalize() {
            Ok(root) => Ok(root),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(self.root.as_path()).map_err(io_error)?;
                self.root.canonicalize().map_err(io_error)
            }
            Err(error) => Err(io_error(error)),
        }
    }
}

fn collect_files(
    root: &Path,
    directory: &Path,
    output: &mut Vec<String>,
) -> Result<(), FileStoreError> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };

    for entry in entries {
        let entry = entry.map_err(io_error)?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, output)?;
        } else if path.is_file()
            && let Ok(relative) = path.strip_prefix(root)
        {
            output.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

fn safe_relative(raw_path: &str) -> Result<PathBuf, FileStoreError> {
    let decoded = percent_decode_str(raw_path)
        .decode_utf8()
        .map_err(|_| FileStoreError::Forbidden(raw_path.to_owned()))?;
    let decoded = decoded.as_ref();
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.contains('\\')
        || decoded.contains('\0')
    {
        return Err(FileStoreError::Forbidden(raw_path.to_owned()));
    }

    let path = Path::new(decoded);
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(FileStoreError::Forbidden(raw_path.to_owned()));
            }
        }
    }
    Ok(path.to_path_buf())
}

fn io_error(error: std::io::Error) -> FileStoreError {
    FileStoreError::Io(error.to_string())
}

/// Returns a best-effort MIME type for an admin file response.
pub fn content_type_for(path: &str, bytes: &[u8]) -> &'static str {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("js" | "mjs") => "application/javascript",
        Some("txt" | "md" | "csv") => "text/plain",
        Some("yaml" | "yml") => "application/yaml",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("webp") => "image/webp",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("gz") => "application/gzip",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        _ => {
            if bytes.is_empty() || std::str::from_utf8(bytes).is_ok() {
                "text/plain"
            } else {
                "application/octet-stream"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileStore, FileStoreError, content_type_for, safe_relative};

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        assert!(matches!(
            safe_relative("../secret"),
            Err(FileStoreError::Forbidden(_))
        ));
        assert!(matches!(
            safe_relative("a/../../secret"),
            Err(FileStoreError::Forbidden(_))
        ));
        assert!(matches!(
            safe_relative("/etc/passwd"),
            Err(FileStoreError::Forbidden(_))
        ));
        assert!(matches!(
            safe_relative("%2e%2e/secret"),
            Err(FileStoreError::Forbidden(_))
        ));
        assert!(safe_relative("nested/file.txt").is_ok());
    }

    #[test]
    fn writes_reads_lists_and_deletes_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = FileStore::new(dir.path());
        store.write("nested/body.txt", b"hello").expect("write");
        assert_eq!(store.list().expect("list"), vec!["nested/body.txt"]);
        assert_eq!(store.read("nested/body.txt").expect("read"), b"hello");
        store.delete("nested/body.txt").expect("delete");
        assert!(store.list().expect("list").is_empty());
        assert_eq!(
            store.read("nested/body.txt").expect_err("missing"),
            FileStoreError::NotFound
        );
    }

    #[test]
    fn detects_content_types() {
        assert_eq!(content_type_for("a.json", b"{}"), "application/json");
        assert_eq!(
            content_type_for("a.bin", &[0xff, 0xfe]),
            "application/octet-stream"
        );
        assert_eq!(content_type_for("a", b"text"), "text/plain");
    }
}
