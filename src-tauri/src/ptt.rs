//! Push-to-talk: раз в 15 мс смотрим, зажата ли клавиша.
//!
//! Глобальная горячая клавиша «съела» бы нажатие во всей системе: буква V/М
//! перестала бы печататься в других программах и доходить до игры.
//! Опрос состояния клавиши ничего не перехватывает и почти не тратит процессор.

use std::{sync::Arc, time::Duration};

use crate::audio::Audio;

#[cfg(target_os = "windows")]
mod os {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vkey: i32) -> i16;
    }
    /// Код клавиши V в Windows (VK_V).
    pub const KEY_V: i32 = 0x56;
    pub fn is_down(key: i32) -> bool {
        unsafe { (GetAsyncKeyState(key) as u16 & 0x8000) != 0 }
    }
}

#[cfg(target_os = "macos")]
mod os {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    }
    /// Код клавиши V на Mac (kVK_ANSI_V).
    pub const KEY_V: i32 = 9;
    pub fn is_down(key: i32) -> bool {
        // 0 = kCGEventSourceStateCombinedSessionState
        unsafe { CGEventSourceKeyState(0, key as u16) }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod os {
    pub const KEY_V: i32 = 0;
    pub fn is_down(_key: i32) -> bool {
        false
    }
}

pub fn start(audio: Arc<Audio>) {
    std::thread::Builder::new()
        .name("tuman-ptt".into())
        .spawn(move || {
            let mut was = false;
            loop {
                let down = os::is_down(os::KEY_V);
                if down != was {
                    audio.set_ptt(down);
                    was = down;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        })
        .expect("не удалось запустить поток push-to-talk");
}
