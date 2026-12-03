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
    Sound(String),
}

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
            "V" => 0x56,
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
    }
    pub fn code(name: &str) -> Option<i32> {
        const F: [i32; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
        const NUM: [i32; 10] = [82, 83, 84, 85, 86, 87, 88, 89, 91, 92];
        Some(match name {
            "V" => 9,
            n if n.starts_with('F') => *F.get(n[1..].parse::<usize>().ok()?.checked_sub(1)?)?,
            n if n.starts_with("Num") => *NUM.get(n[3..].parse::<usize>().ok()?)?,
            _ => return None,
        })
    }
    pub fn is_down(code: i32) -> bool {
        unsafe { CGEventSourceKeyState(0, code as u16) }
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
        assert!(!valid_key("Ж"));
    }
}
