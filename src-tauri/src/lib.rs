pub mod audio;
pub mod net;
mod ptt;

use std::{path::PathBuf, sync::Arc};

use audio::Audio;
use net::{ChatView, Net};
use serde::{Deserialize, Serialize};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, State, WindowEvent,
};
use tokio::sync::OnceCell;

/// Настройки, которые сохраняются между запусками.
#[derive(Serialize, Deserialize, Clone, Default)]
struct Settings {
    nick: String,
    input: Option<String>,
    output: Option<String>,
    open_mic: bool,
}

struct Core {
    data_dir: PathBuf,
    audio: Arc<Audio>,
    net: OnceCell<Arc<Net>>,
    settings: std::sync::Mutex<Settings>,
}

impl Core {
    fn save(&self) {
        let s = self.settings.lock().unwrap().clone();
        if let Ok(json) = serde_json::to_vec_pretty(&s) {
            let _ = std::fs::write(self.data_dir.join("settings.json"), json);
        }
    }

    /// Сеть поднимается один раз; команды ждут, пока она будет готова.
    async fn net(&self, app: &AppHandle) -> Result<Arc<Net>, String> {
        self.net
            .get_or_try_init(|| async {
                let nick = self.settings.lock().unwrap().nick.clone();
                let h = app.clone();
                let events: net::EventSink = Arc::new(move |name, payload| {
                    let _ = h.emit(name, payload);
                });
                let net = Net::start(events, self.data_dir.clone(), nick, self.audio.clone())
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                let n = net.clone();
                self.audio.set_sink(Arc::new(move |pkt| n.broadcast_voice(pkt)));
                Ok(net)
            })
            .await
            .cloned()
    }
}

/// Папка данных: %APPDATA%\Tuman на Windows.
/// Переменная TUMAN_PROFILE даёт второй профиль на том же компе (для проверки).
fn data_dir(app: &AppHandle) -> PathBuf {
    let base = app.path().data_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut dir = base.join("Tuman");
    if let Ok(p) = std::env::var("TUMAN_PROFILE") {
        if !p.is_empty() {
            dir = dir.join(format!("profile-{p}"));
        }
    }
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Serialize)]
struct Me {
    id: String,
    nick: String,
    open_mic: bool,
    input: Option<String>,
    output: Option<String>,
}

#[tauri::command]
async fn get_me(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Me, String> {
    let net = core.net(&app).await?;
    let s = core.settings.lock().unwrap().clone();
    Ok(Me { id: net.id(), nick: s.nick, open_mic: s.open_mic, input: s.input, output: s.output })
}

#[tauri::command]
async fn get_ticket(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<String, String> {
    core.net(&app).await?.ticket().await.map_err(err)
}

#[tauri::command]
async fn set_nick(app: AppHandle, core: State<'_, Arc<Core>>, nick: String) -> Result<(), String> {
    let nick = nick.trim().chars().take(24).collect::<String>();
    if nick.is_empty() {
        return Err("ник не может быть пустым".into());
    }
    core.settings.lock().unwrap().nick = nick.clone();
    core.save();
    core.net(&app).await?.set_nick(nick);
    Ok(())
}

#[tauri::command]
async fn connect(app: AppHandle, core: State<'_, Arc<Core>>, ticket: String) -> Result<(), String> {
    core.net(&app).await?.connect(&ticket).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn send_chat(app: AppHandle, core: State<'_, Arc<Core>>, text: String) -> Result<ChatView, String> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("пустое сообщение".into());
    }
    Ok(core.net(&app).await?.send_chat(text))
}

#[tauri::command]
fn list_devices() -> audio::Devices {
    Audio::list_devices()
}

#[tauri::command]
async fn set_devices(core: State<'_, Arc<Core>>, input: Option<String>, output: Option<String>) -> Result<(), String> {
    {
        let mut s = core.settings.lock().unwrap();
        s.input = input.clone();
        s.output = output.clone();
    }
    core.save();
    let audio = core.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.set_devices(input, output))
        .await
        .map_err(err)?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn set_voice(core: State<'_, Arc<Core>>, open_mic: bool, muted: bool, deafened: bool) {
    core.audio.set_open_mic(open_mic);
    core.audio.set_muted(muted);
    core.audio.set_deafened(deafened);
    core.settings.lock().unwrap().open_mic = open_mic;
    core.save();
}

/// Показать главное окно (из трея).
fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Открыть Туман", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Выйти", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;

    TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().cloned().expect("нет иконки"))
        .tooltip("Туман")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = data_dir(&handle);
            let settings: Settings = std::fs::read(dir.join("settings.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();

            let audio = Audio::new();
            audio.set_open_mic(settings.open_mic);
            let core = Arc::new(Core {
                data_dir: dir,
                audio: audio.clone(),
                net: OnceCell::new(),
                settings: std::sync::Mutex::new(settings.clone()),
            });
            app.manage(core.clone());
            let core_audio = core.audio.clone();

            // Звук и сеть запускаем сразу, не дожидаясь интерфейса.
            std::thread::spawn(move || {
                if let Err(e) = audio.set_devices(settings.input, settings.output) {
                    eprintln!("[audio] старт: {e:#}");
                }
            });
            let h = handle.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = core.net(&h).await {
                    eprintln!("[net] старт: {e}");
                }
            });

            ptt::start(core_audio);

            setup_tray(&handle)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Крестик прячет окно в трей, приложение продолжает работать.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_me,
            get_ticket,
            set_nick,
            connect,
            send_chat,
            list_devices,
            set_devices,
            set_voice
        ])
        .run(tauri::generate_context!())
        .expect("не удалось запустить Туман");
}
