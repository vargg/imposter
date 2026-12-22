//! Reversible replacements held under the collections lock until SQLite commits.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, ErrorKind, Write as _},
    path::{Path, PathBuf},
};

use rusqlite::Transaction;
use serde::Serialize;
use tempfile::NamedTempFile;

use crate::StoreError;

const LOCK: &str = ".imposter.lock";
const RECOVERY: &str = ".imposter-recovery";

pub(super) fn lock(root: &Path) -> io::Result<File> {
    fs::create_dir_all(root)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(LOCK))?;
    file.lock()?;
    check_recovery(root)?;
    Ok(file)
}

pub(super) fn read<T>(root: &Path, load: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let path = root.join(LOCK);
    if let Some(file) = open_lock(&path)? {
        file.lock_shared()?;
        check_recovery(root)?;
        return load();
    }
    let result = load();
    // A first writer creates the lock before doing any work. Discard a snapshot
    // taken across that creation, including errors from an intermediate state.
    if let Some(file) = open_lock(&path)? {
        file.lock_shared()?;
        check_recovery(root)?;
        load()
    } else {
        check_recovery(root)?;
        result
    }
}

fn open_lock(path: &Path) -> io::Result<Option<File>> {
    // A directory prevents writers from opening the lock file. Readers can still
    // load the collection, including on Windows where opening a directory fails.
    if fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return Ok(None);
    }
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn check_recovery(root: &Path) -> io::Result<()> {
    let recovery = root.join(RECOVERY);
    if recovery.try_exists()? {
        return Err(io::Error::other(format!(
            "An interrupted collection save needs recovery. See {}",
            recovery.join("manifest.json").display()
        )));
    }
    Ok(())
}

#[derive(Serialize)]
struct Entry {
    path: String,
    original: Option<String>,
}

struct Change {
    path: PathBuf,
    backup: Option<PathBuf>,
    replacement: Option<NamedTempFile>,
    permissions: Option<fs::Permissions>,
    published: Option<Vec<u8>>,
}

pub(crate) struct Batch {
    _lock: File,
    root: PathBuf,
    recovery: PathBuf,
    changes: Vec<Change>,
    applied: usize,
    created: Vec<PathBuf>,
}

impl Batch {
    pub(super) fn apply(
        root: &Path,
        previous: &BTreeMap<String, Vec<u8>>,
        writes: &BTreeMap<String, Vec<u8>>,
        removals: &[String],
    ) -> Result<Option<Self>, StoreError> {
        if writes.is_empty() && removals.is_empty() {
            return Ok(None);
        }
        let lock = lock(root)
            .map_err(|error| files(format!("Cannot lock {}: {error}", root.display())))?;
        let ordered = || writes.keys().chain(removals).map(String::as_str);
        for path in ordered() {
            verify(root, path, previous.get(path))?;
        }
        let recovery = root.join(RECOVERY);
        let mut recovery_dir = fs::DirBuilder::new();
        recovery_dir.recursive(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            recovery_dir.mode(0o700);
        }
        recovery_dir
            .create(&recovery)
            .map_err(|error| files(format!("Cannot create {}: {error}", recovery.display())))?;
        let mut batch = Self {
            _lock: lock,
            root: root.to_owned(),
            recovery,
            changes: Vec::new(),
            applied: 0,
            created: Vec::new(),
        };
        let result = (|| {
            let mut manifest = Vec::new();
            for (index, name) in ordered().enumerate() {
                manifest.push(
                    batch
                        .stage(name, index, previous.contains_key(name), writes.get(name))
                        .map_err(|error| files(format!("Cannot stage {name}: {error}")))?,
                );
            }
            let bytes = serde_json::to_vec_pretty(&manifest)?;
            atomic_write(&batch.recovery.join("manifest.json"), &bytes).map_err(|error| {
                files(format!(
                    "Cannot write the collection recovery manifest: {error}"
                ))
            })?;
            for path in ordered() {
                verify(root, path, previous.get(path))?;
            }
            for change in &mut batch.changes {
                let outcome = match change.replacement.take() {
                    Some(file) => file
                        .persist(&change.path)
                        .map(|_| ())
                        .map_err(|error| error.error),
                    None => fs::remove_file(&change.path),
                };
                outcome.map_err(|error| {
                    files(format!("Cannot change {}: {error}", change.path.display()))
                })?;
                batch.applied += 1;
            }
            Ok(())
        })();
        match result {
            Ok(()) => Ok(Some(batch)),
            Err(error) => Err(batch.rollback(error)),
        }
    }

    fn stage(
        &mut self,
        name: &str,
        index: usize,
        existed: bool,
        content: Option<&Vec<u8>>,
    ) -> io::Result<Entry> {
        let path = self.root.join(name);
        let original = existed.then(|| format!("{index}.backup"));
        let backup = original.as_ref().map(|name| self.recovery.join(name));
        let permissions = if let Some(backup) = &backup {
            let mut copy = File::create(backup)?;
            io::copy(&mut File::open(&path)?, &mut copy)?;
            copy.sync_all()?;
            Some(fs::metadata(&path)?.permissions())
        } else {
            None
        };
        let replacement = if let Some(bytes) = content {
            let parent = parent(&path);
            for directory in parent.ancestors().take_while(|dir| *dir != self.root) {
                if directory.try_exists()? {
                    break;
                }
                self.created.push(directory.to_owned());
            }
            Some(stage_file(&path, bytes)?)
        } else {
            None
        };
        self.changes.push(Change {
            path,
            backup,
            replacement,
            permissions,
            published: content.cloned(),
        });
        Ok(Entry {
            path: name.to_owned(),
            original,
        })
    }

    fn rollback(mut self, cause: StoreError) -> StoreError {
        // Drop unused staging files before removing directories made by this command.
        self.changes.truncate(self.applied);
        let mut errors = Vec::new();
        for change in self.changes.iter().rev() {
            let result = read_snapshot(&change.path).and_then(|current| {
                if current != change.published {
                    return Err(io::Error::other("the file changed after publication"));
                }
                match &change.backup {
                    Some(backup) => restore(backup, &change.path, change.permissions.as_ref()),
                    None => fs::remove_file(&change.path),
                }
            });
            if let Err(error) = result {
                errors.push(format!("{}: {error}", change.path.display()));
            }
        }
        if errors.is_empty() {
            self.created
                .sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
            for dir in &self.created {
                let _ = fs::remove_dir(dir);
            }
            self.cleanup();
            cause
        } else {
            files(format!(
                "{cause}. Collection rollback failed for {}. Original files and the manifest are in {}",
                errors.join(", "),
                self.recovery.display()
            ))
        }
    }

    fn finish(self) {
        for change in self
            .changes
            .iter()
            .filter(|change| change.published.is_none())
        {
            remove_empty_parents(&self.root, &change.path);
        }
        self.cleanup();
    }

    fn cleanup(&self) {
        if let Err(error) = fs::remove_dir_all(&self.recovery) {
            tracing::warn!(path = %self.recovery.display(), %error, "cannot remove collection recovery directory");
        }
    }
}

pub(crate) fn commit(sql: Transaction<'_>, batch: Option<Batch>) -> Result<(), StoreError> {
    let result = sql.commit().map_err(StoreError::from);
    match (result, batch) {
        (Ok(()), Some(batch)) => {
            batch.finish();
            Ok(())
        }
        (Err(error), Some(batch)) => Err(batch.rollback(error)),
        (result, None) => result,
    }
}

fn files(message: String) -> StoreError {
    StoreError::Files(message)
}

fn read_snapshot(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && !metadata.is_file()
    {
        return Err(io::Error::other("expected a regular file"));
    }
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn verify(root: &Path, path: &str, expected: Option<&Vec<u8>>) -> Result<(), StoreError> {
    let actual = read_snapshot(&root.join(path))
        .map_err(|error| files(format!("Cannot read {path}: {error}")))?;
    if actual.as_ref() != expected {
        return Err(files(format!(
            "{path} changed on disk since Imposter read it; nothing was saved"
        )));
    }
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new("."))
}

fn stage_file(path: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let dir = parent(path);
    fs::create_dir_all(dir)?;
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    stage_file(path, bytes)?
        .persist(path)
        .map(|_| ())
        .map_err(|error| error.error)
}

fn restore(backup: &Path, path: &Path, permissions: Option<&fs::Permissions>) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(parent(path))?;
    io::copy(&mut File::open(backup)?, &mut file)?;
    file.as_file().sync_all()?;
    if let Some(permissions) = permissions {
        file.as_file().set_permissions(permissions.clone())?;
    }
    file.persist(path).map(|_| ()).map_err(|error| error.error)
}

fn remove_empty_parents(root: &Path, file: &Path) {
    for dir in parent(file)
        .ancestors()
        .take_while(|dir| *dir != root && dir.starts_with(root))
    {
        if fs::remove_dir(dir).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_at_the_lock_path_blocks_writers_but_not_readers() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let lock_path = root.join(LOCK);
        fs::create_dir(&lock_path).unwrap();

        assert!(lock(root).is_err());
        assert!(open_lock(&lock_path).unwrap().is_none());
        assert_eq!(read(root, || Ok("readable")).unwrap(), "readable");
    }
}
