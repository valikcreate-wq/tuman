//! Журнал (SPEC 3.12): %APPDATA%\Tuman\logs\ГГГГ-ММ-ДД.log, хранится 7 дней.
//! По нему «Сообщить о баге» отправляет админу, что происходило.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

static LOG: OnceLock<(PathBuf, Mutex<Option<(String, File)>>)> = OnceLock::new();

pub fn init(data_dir: &Path) {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    // Старше 7 дней удаляем.
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let week = std::time::Duration::from_secs(7 * 24 * 3600);
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).map(|t| t.elapsed().unwrap_or_default() > week).unwrap_or(false);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let _ = LOG.set((dir, Mutex::new(None)));
}

pub fn write(line: &str) {
    eprintln!("{line}");
    let Some((dir, file)) = LOG.get() else { return };
    let now = chrono::Local::now();
    let day = now.format("%Y-%m-%d").to_string();
    let mut f = file.lock().unwrap();
    if f.as_ref().map(|(d, _)| d != &day).unwrap_or(true) {
        *f = OpenOptions::new().create(true).append(true).open(dir.join(format!("{day}.log"))).ok().map(|h| (day, h));
    }
    if let Some((_, h)) = f.as_mut() {
        let _ = writeln!(h, "{} {line}", now.format("%H:%M:%S"));
    }
}

/// Последние `max` байт журнала за сегодня и вчера: для отчёта о баге.
pub fn tail(max: usize) -> String {
    let Some((dir, _)) = LOG.get() else { return String::new() };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "log")).collect())
        .unwrap_or_default();
    files.sort();
    let mut all = String::new();
    for p in files.iter().rev().take(2).rev() {
        if let Ok(t) = std::fs::read_to_string(p) {
            all.push_str(&format!("===== {} =====\n", p.file_name().unwrap_or_default().to_string_lossy()));
            all.push_str(&t);
        }
    }
    if all.len() > max {
        let mut cut = all.len() - max;
        while !all.is_char_boundary(cut) {
            cut += 1;
        }
        all = all[cut..].to_string();
    }
    all
}

#[macro_export]
macro_rules! tlog {
    ($($arg:tt)*) => { $crate::logs::write(&format!($($arg)*)) };
}
