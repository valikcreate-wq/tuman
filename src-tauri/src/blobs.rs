//! Файлы, картинки (SPEC 3.4). Хранятся по хешу BLAKE3 в папке blobs.
//! Хеш проверяется после скачивания: подменить файл по дороге нельзя.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

pub const MAX_FILE: u64 = 25 * 1024 * 1024;

pub struct Blobs {
    dir: PathBuf,
}

pub fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn valid(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Blobs {
    pub fn new(data_dir: &Path) -> Self {
        let dir = data_dir.join("blobs");
        let _ = std::fs::create_dir_all(&dir);
        Self { dir }
    }
    fn path(&self, h: &str) -> Option<PathBuf> {
        valid(h).then(|| self.dir.join(h))
    }
    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        if bytes.len() as u64 > MAX_FILE {
            bail!("файл больше 25 МБ");
        }
        let h = hash(bytes);
        let p = self.path(&h).expect("хеш всегда верный");
        if !p.exists() {
            let tmp = p.with_extension("part");
            std::fs::write(&tmp, bytes)?;
            std::fs::rename(tmp, p)?;
        }
        Ok(h)
    }
    pub fn get(&self, h: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path(h)?).ok()
    }
    pub fn remove(&self, h: &str) {
        if let Some(p) = self.path(h) {
            let _ = std::fs::remove_file(p);
        }
    }
    pub fn has(&self, h: &str) -> bool {
        self.path(h).is_some_and(|p| p.exists())
    }
    /// Сохранить скачанное, только если содержимое совпало с хешем.
    pub fn put_verified(&self, h: &str, bytes: &[u8]) -> Result<()> {
        if hash(bytes) != h {
            bail!("файл пришёл повреждённым или подменённым");
        }
        self.put(bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn put_get_verify() {
        let d = std::env::temp_dir().join(format!("tuman-blobs-{}", std::process::id()));
        let b = Blobs::new(&d);
        let h = b.put(b"hello").unwrap();
        assert_eq!(b.get(&h).unwrap(), b"hello");
        assert!(b.put_verified(&h, b"HELLO").is_err(), "подмена не проходит");
        assert!(b.get("../../etc/passwd").is_none(), "путь только по хешу");
        assert!(b.put(&vec![0u8; (MAX_FILE + 1) as usize]).is_err());
    }
}
