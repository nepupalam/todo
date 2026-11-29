use crate::model::{Document, Page, SCHEMA_VERSION};
use serde::Deserialize;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

pub struct Storage {
    path: PathBuf,
    _lock: File,
}

pub enum Loaded {
    Current(Document),
    Backup {
        document: Document,
        reason: io::Error,
    },
}

impl Storage {
    pub fn open() -> io::Result<(Self, Loaded)> {
        Self::open_in(data_directory()?)
    }

    fn open_in(path: PathBuf) -> io::Result<(Self, Loaded)> {
        fs::create_dir_all(&path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.join("tasks.lock"))?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => io::Error::new(
                ErrorKind::WouldBlock,
                "Список задач уже открыт в другом окне.",
            ),
            std::fs::TryLockError::Error(error) => error,
        })?;

        let storage = Self {
            path: path.join("tasks.json"),
            _lock: lock,
        };
        let loaded = match read(&storage.path) {
            Ok(document) => Loaded::Current(document),
            Err(reason) => match read(&storage.backup_path()) {
                Ok(document) => Loaded::Backup { document, reason },
                Err(backup)
                    if reason.kind() == ErrorKind::NotFound
                        && backup.kind() == ErrorKind::NotFound =>
                {
                    Loaded::Current(Document::default())
                }
                Err(backup) if backup.kind() == ErrorKind::NotFound => return Err(reason),
                Err(backup) => {
                    return Err(io::Error::other(format!(
                        "tasks.json: {reason}\ntasks.json.bak: {backup}"
                    )));
                }
            },
        };
        Ok((storage, loaded))
    }

    pub fn save(&self, document: &Document) -> io::Result<()> {
        let pending = prepare(&self.path, &serde_json::to_vec_pretty(document)?)?;
        match fs::read(&self.path) {
            Ok(bytes) if read_bytes(&bytes).is_ok() => {
                let backup = self.backup_path();
                let pending_backup = prepare(&backup, &bytes)?;
                fs::rename(pending_backup, backup)?;
            }
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        fs::rename(pending, &self.path)
    }

    pub fn recover(&self, document: &Document) -> io::Result<()> {
        // Retain the original bytes in a separate file and leave the backup intact.
        match File::open(&self.path) {
            Ok(mut original) => {
                for index in 0.. {
                    let extension = if index == 0 {
                        "json.corrupt".to_owned()
                    } else {
                        format!("json.corrupt-{index}")
                    };
                    match OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(self.path.with_extension(extension))
                    {
                        Ok(mut saved) => {
                            io::copy(&mut original, &mut saved)?;
                            saved.sync_all()?;
                            break;
                        }
                        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
                        Err(error) => return Err(error),
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let pending = prepare(&self.path, &serde_json::to_vec_pretty(document)?)?;
        fs::rename(pending, &self.path)
    }

    fn backup_path(&self) -> PathBuf {
        self.path.with_extension("json.bak")
    }
}

fn prepare(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let pending = path.with_file_name(format!(
        "{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let mut file = File::create(&pending)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(pending)
}

fn read(path: &Path) -> io::Result<Document> {
    read_bytes(&fs::read(path)?)
}

fn read_bytes(bytes: &[u8]) -> io::Result<Document> {
    let mut document = decode(serde_json::from_slice(bytes)?)?;
    document.assign_ids();
    Ok(document)
}

fn decode(value: serde_json::Value) -> io::Result<Document> {
    match value
        .get("schemaVersion")
        .and_then(serde_json::Value::as_u64)
    {
        Some(1) => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct PreviousFile {
                #[serde(default)]
                always_on_top: bool,
                #[serde(flatten)]
                page: Page,
            }
            let previous = serde_json::from_value::<PreviousFile>(value)?;
            Ok(Document {
                always_on_top: previous.always_on_top,
                pages: vec![previous.page],
                ..Document::default()
            })
        }
        Some(version) if version == u64::from(SCHEMA_VERSION) => Ok(serde_json::from_value(value)?),
        _ => Err(io::Error::new(
            ErrorKind::InvalidData,
            "Unknown tasks.json version.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn previous_tasks_are_loaded_as_one_page() {
        let old = json!({"schemaVersion": 1, "title": "Проект", "alwaysOnTop": true, "tasks": [
            {"text": "Задача", "done": true, "children": [
                {"text": "Подпункт", "done": false, "comment": "заметка"}
            ]}
        ]});
        let document = decode(old).unwrap();
        assert_eq!(document.schema_version, SCHEMA_VERSION);
        assert!(document.always_on_top);
        assert_eq!(document.pages[0].title, "Проект");
        assert!(document.pages[0].tasks[0].item.done);
        assert_eq!(document.pages[0].tasks[0].children[0].comment, "заметка");
        let saved = decode(serde_json::to_value(document).unwrap()).unwrap();
        assert_eq!(saved.pages.len(), 1);
    }

    #[test]
    fn restores_only_an_accepted_backup_and_keeps_the_damaged_file() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("todo-backup-test-{}-{suffix}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let (storage, _) = Storage::open_in(dir.clone()).unwrap();
        let mut document = Document::default();
        document.pages.push(Page {
            title: "Before".into(),
            ..Page::default()
        });
        document.assign_ids();
        storage.save(&document).unwrap();
        document.pages[0].title = "After".into();
        storage.save(&document).unwrap();
        drop(storage);

        let data = dir.join("tasks.json");
        let backup = dir.join("tasks.json.bak");
        let saved_backup = fs::read(&backup).unwrap();
        fs::write(&data, b"malformed").unwrap();
        let (storage, loaded) = Storage::open_in(dir.clone()).unwrap();
        let Loaded::Backup { document, .. } = loaded else {
            panic!("No backup offered")
        };
        assert_eq!(document.pages[0].title, "Before");
        assert_eq!(fs::read(&data).unwrap(), b"malformed");
        storage.recover(&document).unwrap();
        assert_eq!(read(&data).unwrap().pages[0].title, "Before");
        assert_eq!(fs::read(&backup).unwrap(), saved_backup);
        let damaged = dir.join("tasks.json.corrupt");
        assert_eq!(fs::read(&damaged).unwrap(), b"malformed");
        drop(storage);
        for file in [data, backup, damaged, dir.join("tasks.lock")] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}

pub fn data_directory() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let path = env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(|value| PathBuf::from(value).join("ToDo"));

    #[cfg(not(windows))]
    let path = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|value| PathBuf::from(value).join(".local/share"))
        })
        .map(|path| path.join("todo"));

    path.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Папка данных пользователя недоступна."))
}
