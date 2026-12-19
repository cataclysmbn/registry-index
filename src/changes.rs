//! Selecting the manifest files to check.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

use regress::Regex;

use crate::js;

static MANIFEST_EXTENSION: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\.(?:ya?ml|json)$", "i"));

pub fn is_manifest(path: &str) -> bool {
    js::is_match(&MANIFEST_EXTENSION, path)
}

/// Templates (`_*`) and dotfiles are never validated.
pub fn is_skipped(file: &str) -> bool {
    let name = crate::manifest::basename(file);
    name.starts_with('_') || name.starts_with('.')
}

/// One entry of `git diff --name-status -z` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub status: String,
    pub code: String,
    pub file: String,
    /// The source path of a rename or copy.
    pub old_file: Option<String>,
}

/// `path.resolve(root, file)` without touching the file system.
fn resolve(root: &Path, file: &str) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in root.join(file).components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

/// Reads the manifest changes from NUL-delimited `git diff --name-status -z -M -C` output.
pub fn read_changes(changes_file: &Path, root: &Path) -> io::Result<Vec<Change>> {
    let text = fs::read_to_string(changes_file)?;
    let mut records = text.split('\0').filter(|record| !record.is_empty());
    let mut changes = Vec::new();
    while let Some(status) = records.next() {
        let code: String = status.chars().take(1).collect();
        let first = records.next().unwrap_or_default();
        let renamed = code == "R" || code == "C";
        let second = if renamed { records.next() } else { None };
        let file = second.unwrap_or(first);
        let relative = resolve(root, file);
        let relative = relative
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .unwrap_or_default();
        if relative.starts_with("manifests/") && is_manifest(relative) {
            changes.push(Change {
                status: status.into(),
                code,
                file: file.into(),
                old_file: renamed.then(|| first.into()),
            });
        }
    }
    Ok(changes)
}

/// The manifest files at `path`: the file itself or the files directly inside the directory.
fn manifests_at(path: &Path) -> io::Result<Vec<PathBuf>> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_dir() {
        let manifest = metadata.is_file() && is_manifest(&path.to_string_lossy());
        return Ok(Vec::from_iter(manifest.then(|| path.to_path_buf())));
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && is_manifest(&entry.file_name().to_string_lossy()) {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Lists the manifest files under `paths` (default `manifests/`) in sorted order. Keeps
/// unreadable paths in the list so that validation reports them.
pub fn manifest_files(root: &Path, paths: &[String]) -> Vec<String> {
    let default = [root.join("manifests").to_string_lossy().into_owned()];
    let requested = if paths.is_empty() {
        &default[..]
    } else {
        paths
    };
    let mut files = Vec::new();
    for requested in requested {
        let absolute = resolve(root, requested);
        match manifests_at(&absolute) {
            Ok(found) => files.extend(found),
            Err(error) => {
                eprintln!("Could not read {requested}: {error}");
                files.push(absolute);
            }
        }
    }
    let mut files: Vec<String> = files
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    files.sort();
    files
}
