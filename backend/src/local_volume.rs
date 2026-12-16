//! Identity of the disk behind `TEMP_DIR`.
//!
//! The API and the workers on one machine mount the same media volume. A
//! worker on another machine has its own. The id is a random value stored in
//! `TEMP_DIR/.volume-id`, so every process sharing the directory reads the same
//! file and no setting has to be kept in step between containers.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use uuid::Uuid;

pub const FILE_NAME: &str = ".volume-id";
/// Redis key holding the API's volume id, so a worker can tell whether it
/// shares the API's disk.
pub const API_VOLUME_KEY: &str = "rabclip:media-volume:api";

fn cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The id of the disk behind `temp_dir` (the configured `TEMP_DIR` by default).
pub fn volume_id(temp_dir: Option<&Path>) -> std::io::Result<String> {
    let root = match temp_dir {
        Some(path) => path.to_path_buf(),
        None => PathBuf::from(&crate::config::config().temp_dir),
    };
    let key = root.to_string_lossy().to_string();

    if let Ok(guard) = cache().lock() {
        if let Some(cached) = guard.get(&key) {
            return Ok(cached.clone());
        }
    }

    fs::create_dir_all(&root)?;
    let path = root.join(FILE_NAME);
    let mut value = read_volume_id(&path);

    if value.is_none() {
        let candidate = Uuid::new_v4().simple().to_string();
        let temporary = root.join(format!("{FILE_NAME}.{candidate}"));
        write_and_sync(&temporary, &candidate)?;

        // `hard_link` publishes the complete file or fails because another
        // process published its id first, so a reader never sees half a file.
        match fs::hard_link(&temporary, &path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => {
                // No hard links here. Only replace a missing or unreadable file.
                if read_volume_id(&path).is_none() {
                    fs::rename(&temporary, &path)?;
                }
            }
        }
        let _ = fs::remove_file(&temporary);
        value = read_volume_id(&path);
        if value.is_none() {
            // Guessing here would let two processes on one disk disagree.
            return Err(std::io::Error::other(format!(
                "Could not establish a volume id in {}",
                root.display()
            )));
        }
    }

    let value = value.expect("volume id was established");
    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, value.clone());
    }
    Ok(value)
}

fn write_and_sync(path: &Path, value: &str) -> std::io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(value.as_bytes())?;
    file.sync_all()
}

fn read_volume_id(path: &Path) -> Option<String> {
    let value = fs::read_to_string(path).ok()?.trim().to_string();
    if value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(value.to_ascii_lowercase())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_id_is_stable_and_hex() {
        let directory = tempfile::tempdir().unwrap();
        let first = volume_id(Some(directory.path())).unwrap();
        assert_eq!(first.len(), 32);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));

        let second = volume_id(Some(directory.path())).unwrap();
        assert_eq!(first, second);
        assert!(directory.path().join(FILE_NAME).exists());
    }

    #[test]
    fn a_second_call_after_cache_clear_reads_the_same_file() {
        let directory = tempfile::tempdir().unwrap();
        let first = volume_id(Some(directory.path())).unwrap();
        cache().lock().unwrap().clear();
        let second = volume_id(Some(directory.path())).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn existing_valid_id_is_reused() {
        let directory = tempfile::tempdir().unwrap();
        let expected = "0123456789abcdef0123456789abcdef";
        fs::write(directory.path().join(FILE_NAME), expected).unwrap();
        cache().lock().unwrap().clear();
        assert_eq!(volume_id(Some(directory.path())).unwrap(), expected);
    }

    #[test]
    fn read_volume_id_rejects_non_hex() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        fs::write(&path, "z".repeat(32)).unwrap();
        assert_eq!(read_volume_id(&path), None);
    }
}
