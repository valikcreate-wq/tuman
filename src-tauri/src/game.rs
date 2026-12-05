//! Игровой режим и автостатус (SPEC 3.5, 3.10).
//!
//! Раз в 2 секунды: какая игра запущена (по списку процессов) и не развёрнуто ли
//! окно на переднем плане на весь экран. Ядро само решает, что делать с окном.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

/// Известные игры: имя процесса → как показывать друзьям.
pub const KNOWN_GAMES: &[(&str, &str)] = &[
    ("cs2.exe", "CS2"),
    ("cs2", "CS2"),
    ("dota2.exe", "Dota 2"),
    ("dota2", "Dota 2"),
    ("valorant-win64-shipping.exe", "Valorant"),
    ("r5apex.exe", "Apex Legends"),
    ("r5apex_dx12.exe", "Apex Legends"),
    ("fortniteclient-win64-shipping.exe", "Fortnite"),
    ("tslgame.exe", "PUBG"),
    ("gta5.exe", "GTA V"),
    ("gta5_enhanced.exe", "GTA V"),
    ("rustclient.exe", "Rust"),
    ("deadlock.exe", "Deadlock"),
    ("league of legends.exe", "League of Legends"),
    ("overwatch.exe", "Overwatch 2"),
    ("rainbowsix.exe", "Rainbow Six Siege"),
    ("destiny2.exe", "Destiny 2"),
    ("eldenring.exe", "Elden Ring"),
    ("marvel-win64-shipping.exe", "Marvel Rivals"),
    ("minecraft.windows.exe", "Minecraft"),
    ("warframe.x64.exe", "Warframe"),
    ("helldivers2.exe", "Helldivers 2"),
    ("cod.exe", "Call of Duty"),
    ("thefinals.exe", "The Finals"),
];

/// Игра, которую видно друзьям: «В игре · CS2 · 40 мин».
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Playing {
    pub name: String,
    pub since: u64,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub game: Option<String>,
    pub fullscreen: bool,
}

impl Snapshot {
    pub fn in_game(&self) -> bool {
        self.game.is_some() || self.fullscreen
    }
}

pub struct Detector {
    sys: Option<System>,
    extra: Vec<(String, String)>,
}

impl Detector {
    pub fn new(extra: Vec<(String, String)>) -> Self {
        Self { sys: System::new().ok(), extra }
    }

    pub fn game_for(&self, process: &str) -> Option<String> {
        let p = process.to_lowercase();
        self.extra
            .iter()
            .find(|(exe, _)| exe.to_lowercase() == p)
            .map(|(_, n)| n.clone())
            .or_else(|| KNOWN_GAMES.iter().find(|(exe, _)| *exe == p).map(|(_, n)| n.to_string()))
    }

    pub fn snapshot(&mut self) -> Snapshot {
        let mut game = None;
        if let Some(sys) = self.sys.as_mut() {
            // Только имена процессов: самый дешёвый вариант опроса.
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
            let names: Vec<String> = sys.processes().values().map(|p| p.name().to_string_lossy().into_owned()).collect();
            game = names.iter().find_map(|n| self.game_for(n));
        }
        Snapshot { game, fullscreen: os::foreground_is_fullscreen() }
    }
}

/// Сколько окно может пробыть свёрнутым в трей, прежде чем его выгрузить из памяти.
pub const UNFOCUSED_UNLOAD: Duration = Duration::from_secs(60);
pub const POLL: Duration = Duration::from_secs(2);

/// Решение «выгрузить окно»: в игре или долго свёрнуто в трей.
pub fn should_unload(snap: &Snapshot, unfocused_since: Option<Instant>, game_mode: bool, unload_idle: bool) -> bool {
    (game_mode && snap.in_game()) || (unload_idle && unfocused_since.is_some_and(|t| t.elapsed() >= UNFOCUSED_UNLOAD))
}

#[cfg(target_os = "windows")]
mod os {
    #![allow(non_snake_case, clippy::upper_case_acronyms)]
    use std::ffi::c_void;

    type HWND = *mut c_void;
    type HMONITOR = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MONITORINFO {
        cbSize: u32,
        rcMonitor: RECT,
        rcWork: RECT,
        dwFlags: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> HWND;
        fn GetShellWindow() -> HWND;
        fn GetDesktopWindow() -> HWND;
        fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
        fn MonitorFromWindow(hwnd: HWND, flags: u32) -> HMONITOR;
        fn GetMonitorInfoW(mon: HMONITOR, info: *mut MONITORINFO) -> i32;
        fn GetClassNameW(hwnd: HWND, name: *mut u16, max: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
        fn IsZoomed(hwnd: HWND) -> i32;
        fn GetWindowLongW(hwnd: HWND, index: i32) -> i32;
    }

    const GWL_STYLE: i32 = -16;
    const WS_CAPTION: u32 = 0x00C0_0000;

    const MONITOR_DEFAULTTONEAREST: u32 = 2;

    /// Окно на переднем плане закрывает весь монитор (игра или видео на весь экран).
    pub fn foreground_is_fullscreen() -> bool {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() || hwnd == GetShellWindow() || hwnd == GetDesktopWindow() {
                return false;
            }
            // Рабочий стол тоже «на весь экран», его пропускаем.
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            let class = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
            if class == "Progman" || class == "WorkerW" || class == "Shell_TrayWnd" {
                return false;
            }
            // Своё окно не считаем.
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == std::process::id() {
                return false;
            }
            // Развёрнутое окно (браузер, проводник) на Windows вылезает за края монитора
            // на несколько пикселей. Это не игра: игры на весь экран не «развёрнуты» и без заголовка.
            if IsZoomed(hwnd) != 0 {
                return false;
            }
            if (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION) == WS_CAPTION {
                return false;
            }
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r) == 0 {
                return false;
            }
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(mon, &mut mi) == 0 {
                return false;
            }
            let m = mi.rcMonitor;
            r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod os {
    /// Не Windows: по полноэкранности не определяем, только по списку игр.
    pub fn foreground_is_fullscreen() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_and_unload_rules() {
        let d = Detector::new(vec![("MyGame.EXE".into(), "Моя игра".into())]);
        assert_eq!(d.game_for("CS2.exe").as_deref(), Some("CS2"));
        assert_eq!(d.game_for("mygame.exe").as_deref(), Some("Моя игра"));
        assert_eq!(d.game_for("chrome.exe"), None);

        let idle = Snapshot::default();
        let cs = Snapshot { game: Some("CS2".into()), fullscreen: false };
        let fs = Snapshot { game: None, fullscreen: true };
        assert!(should_unload(&cs, None, true, true));
        assert!(should_unload(&fs, None, true, true));
        assert!(!should_unload(&cs, None, false, true), "игровой режим выключен");
        assert!(!should_unload(&idle, Some(Instant::now()), true, true), "только что ушёл из окна");
        assert!(should_unload(&idle, Some(Instant::now() - Duration::from_secs(61)), true, true));
        assert!(!should_unload(&idle, Some(Instant::now() - Duration::from_secs(61)), true, false));

        // Опрос настоящей системы не падает и быстрый.
        let mut d = Detector::new(vec![]);
        let t = Instant::now();
        let _ = d.snapshot();
        let _ = d.snapshot();
        println!("два опроса процессов: {} мс", t.elapsed().as_millis());
    }
}
