//! Горячие клавиши: V (говорить), F8 (клип), F9 (призыв), свои клавиши для звуков.
//!
//! Раз в 15 мс смотрим, зажата ли клавиша. Глобальная горячая клавиша «съела» бы
//! нажатие во всей системе, а опрос ничего не перехватывает: буква В/М печатается,
//! F8 и F9 доходят до игры.

use std::{
    sync::{Arc, RwLock},
    time::Duration,
};

use crate::audio::Audio;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Ptt,
    Clip,
    Summon,
    Mute,
    Deafen,
    Sound(String),
}

/// Клавиши, которые можно назначить действиям (говорить, микрофон, звук, клип, призыв).
pub const ACTION_KEYS: &[&str] = &[
    "V", "B", "C", "X", "Z", "Mouse4", "Mouse5", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11",
    "F12", "Num0", "Num1", "Num2", "Num3", "Num4", "Num5", "Num6", "Num7", "Num8", "Num9",
];

/// Клавиши, которые можно назначить звукам.
pub const SOUND_KEYS: &[&str] = &[
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F10", "F11", "F12", "Num0", "Num1", "Num2", "Num3", "Num4", "Num5",
    "Num6", "Num7", "Num8", "Num9",
];

#[cfg(target_os = "windows")]
mod os {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vkey: i32) -> i16;
    }
    pub fn code(name: &str) -> Option<i32> {
        Some(match name {
            "Mouse4" => 0x05, // VK_XBUTTON1: боковая кнопка мыши «назад»
            "Mouse5" => 0x06, // VK_XBUTTON2: «вперёд»
            n if n.len() == 1 && n.as_bytes()[0].is_ascii_uppercase() => n.as_bytes()[0] as i32,
            n if n.starts_with('F') => 0x6F + n[1..].parse::<i32>().ok().filter(|x| (1..=12).contains(x))?,
            n if n.starts_with("Num") => 0x60 + n[3..].parse::<i32>().ok().filter(|x| (0..=9).contains(x))?,
            _ => return None,
        })
    }
    pub fn is_down(code: i32) -> bool {
        unsafe { (GetAsyncKeyState(code) as u16 & 0x8000) != 0 }
    }
}

#[cfg(target_os = "macos")]
mod os {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
        fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    }
    /// Кнопки мыши кодируем числами 1000+, чтобы не путать с клавишами.
    const MOUSE: i32 = 1000;
    pub fn code(name: &str) -> Option<i32> {
        const F: [i32; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
        const NUM: [i32; 10] = [82, 83, 84, 85, 86, 87, 88, 89, 91, 92];
        Some(match name {
            "V" => 9,
            "B" => 11,
            "C" => 8,
            "X" => 7,
            "Z" => 6,
            "Mouse4" => MOUSE + 3,
            "Mouse5" => MOUSE + 4,
            n if n.starts_with('F') => *F.get(n[1..].parse::<usize>().ok()?.checked_sub(1)?)?,
            n if n.starts_with("Num") => *NUM.get(n[3..].parse::<usize>().ok()?)?,
            _ => return None,
        })
    }
    pub fn is_down(code: i32) -> bool {
        unsafe {
            if code >= MOUSE {
                CGEventSourceButtonState(0, (code - MOUSE) as u32)
            } else {
                CGEventSourceKeyState(0, code as u16)
            }
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod os {
    pub fn code(_: &str) -> Option<i32> {
        None
    }
    pub fn is_down(_: i32) -> bool {
        false
    }
}

pub fn valid_key(name: &str) -> bool {
    os::code(name).is_some()
}

pub type Bindings = Arc<RwLock<Vec<(String, Action)>>>;

pub fn default_bindings() -> Vec<(String, Action)> {
    vec![("V".into(), Action::Ptt), ("F8".into(), Action::Clip), ("F9".into(), Action::Summon)]
}

/// Назначенные клавиши действий (что можно переназначить в настройках).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct Binds {
    pub ptt: Option<String>,
    pub mute: Option<String>,
    pub deafen: Option<String>,
    pub clip: Option<String>,
    pub summon: Option<String>,
}

impl Default for Binds {
    fn default() -> Self {
        Self { ptt: Some("V".into()), mute: None, deafen: None, clip: Some("F8".into()), summon: Some("F9".into()) }
    }
}

impl Binds {
    /// Убрать несуществующие клавиши; одна клавиша = одно действие (оставляем первое).
    pub fn sanitize(mut self) -> Self {
        let mut used: Vec<String> = vec![];
        for k in [&mut self.ptt, &mut self.mute, &mut self.deafen, &mut self.clip, &mut self.summon] {
            if let Some(name) = k.clone() {
                if !ACTION_KEYS.contains(&name.as_str()) || used.contains(&name) {
                    *k = None;
                } else {
                    used.push(name);
                }
            }
        }
        self
    }
    pub fn list(&self) -> Vec<(String, Action)> {
        let mut v = vec![];
        for (k, a) in [
            (&self.ptt, Action::Ptt),
            (&self.mute, Action::Mute),
            (&self.deafen, Action::Deafen),
            (&self.clip, Action::Clip),
            (&self.summon, Action::Summon),
        ] {
            if let Some(k) = k {
                v.push((k.clone(), a));
            }
        }
        v
    }
    pub fn uses(&self, key: &str) -> bool {
        [&self.ptt, &self.mute, &self.deafen, &self.clip, &self.summon].iter().any(|k| k.as_deref() == Some(key))
    }
}

pub fn start(audio: Arc<Audio>, bindings: Bindings, on_press: Arc<dyn Fn(Action) + Send + Sync>) {
    std::thread::Builder::new()
        .name("tuman-keys".into())
        .spawn(move || {
            let mut was: Vec<bool> = vec![];
            loop {
                let list = bindings.read().unwrap().clone();
                was.resize(list.len(), false);
                for (i, (key, action)) in list.iter().enumerate() {
                    let Some(code) = os::code(key) else { continue };
                    let down = os::is_down(code);
                    if down != was[i] {
                        was[i] = down;
                        match action {
                            Action::Ptt => audio.set_ptt(down),
                            a if down => on_press(a.clone()),
                            _ => {}
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        })
        .expect("не удалось запустить поток горячих клавиш");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_names() {
        for k in ["V", "F8", "F9", "F12", "Num0", "Num9"] {
            assert!(valid_key(k) || cfg!(not(any(target_os = "windows", target_os = "macos"))), "{k}");
        }
        assert!(!valid_key("F13"));
        let b = Binds { ptt: Some("V".into()), mute: Some("V".into()), deafen: Some("Ж".into()), clip: None, summon: Some("Mouse4".into()) }.sanitize();
        assert_eq!(b.mute, None, "клавиша V уже занята разговором");
        assert_eq!(b.deafen, None, "такой клавиши нет");
        assert_eq!(b.summon.as_deref(), Some("Mouse4"));
        assert!(!valid_key("Ж"));
    }
}
