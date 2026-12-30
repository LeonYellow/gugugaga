//! Tokens and passwords for services the user connects, in a file only they can read. The keychain
//! is left alone: this app never asks for it.

use serde_json::{json, Value};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::host::lock;

pub struct Secrets {
    path: PathBuf,
    all: Mutex<Option<Value>>,
}

impl Secrets {
    pub fn at(data: &Path) -> Self {
        Self {
            path: data.join("secrets.json"),
            all: Mutex::default(),
        }
    }

    fn with<T>(&self, work: impl FnOnce(&mut Value) -> T) -> T {
        let mut all = lock(&self.all);
        let all = all.get_or_insert_with(|| {
            let text = std::fs::read_to_string(&self.path).unwrap_or_default();
            serde_json::from_str(&text).unwrap_or_else(|_| json!({}))
        });
        work(all)
    }

    pub fn get(&self, name: &str) -> Value {
        self.with(|all| all[name].clone())
    }

    /// Null takes it away.
    pub fn set(&self, name: &str, value: Value) -> Result<(), String> {
        let text = self.with(|all| {
            if value.is_null() {
                let _ = all.as_object_mut().and_then(|it| it.shift_remove(name));
            } else {
                all[name] = value;
            }
            all.to_string()
        });
        let part = self.path.with_extension("tmp");
        let _ = std::fs::remove_file(&part);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        options
            .open(&part)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .and_then(|()| std::fs::rename(&part, &self.path))
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_the_user_can_read_them() {
        let folder = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let secrets = Secrets::at(&folder);
        secrets.set("a", json!({ "token": "x" })).unwrap();
        secrets.set("b", json!(1)).unwrap();
        secrets.set("b", Value::Null).unwrap();
        assert_eq!(Secrets::at(&folder).get("a")["token"], "x");
        assert!(Secrets::at(&folder).get("b").is_null());
        #[cfg(unix)]
        {
            let mode = folder
                .join("secrets.json")
                .metadata()
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
