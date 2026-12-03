mod admin_pub;
pub mod audio;
pub mod auth;
pub mod blobs;
pub mod chat;
pub mod game;
pub mod net;
mod ptt;

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

use audio::Audio;
use net::{ChatView, GroupView, MemberView, Net, RequestView, StateView};
use serde::{Deserialize, Serialize};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, RunEvent, State, WebviewWindowBuilder, WindowEvent,
};
use tokio::sync::OnceCell;

/// Настройки, которые сохраняются между запусками.
#[derive(Serialize, Deserialize, Clone, Default)]
struct Settings {
    nick: String,
    input: Option<String>,
    output: Option<String>,
    open_mic: bool,
    #[serde(default)]
    noise: audio::Noise,
    /// Громкость друзей для меня: ключ компа → 0.0..2.0
    #[serde(default)]
    volumes: std::collections::HashMap<String, f32>,
    /// В голосе какой группы быть при запуске. По умолчанию «Общий».
    #[serde(default = "default_voice")]
    voice: Option<String>,
    /// Игровой режим: в игре окно закрывается целиком
    #[serde(default = "yes")]
    game_mode: bool,
    /// Выгружать окно, если оно 60 сек без внимания
    #[serde(default = "yes")]
    unload_idle: bool,
    /// Свои игры: имя процесса → название
    #[serde(default)]
    games_extra: Vec<(String, String)>,
}

fn yes() -> bool {
    true
}

fn default_voice() -> Option<String> {
    Some(chat::GENERAL.into())
}

struct Core {
    /// Окно без фокуса (или спрятано) с этого момента
    unfocused_since: Mutex<Option<Instant>>,
    /// Окно закрыто из-за игры: вернуть, когда игра закончится
    closed_for_game: AtomicBool,
    first_window: AtomicBool,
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
                let admin_pub = admin_public().map_err(|e| e.to_string())?;
                let net = Net::start(events, self.data_dir.clone(), nick, self.audio.clone(), admin_pub)
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                let n = net.clone();
                self.audio.set_sink(Arc::new(move |pkt| n.broadcast_voice(pkt)));
                let voice = self.settings.lock().unwrap().voice.clone();
                if net.set_voice(voice).is_err() {
                    let _ = net.set_voice(Some(chat::GENERAL.into()));
                }
                Ok(net)
            })
            .await
            .cloned()
    }
}

/// Открытый ключ админа, вшитый в сборку.
pub fn admin_public() -> anyhow::Result<iroh::PublicKey> {
    admin_pub::ADMIN_PUBLIC_HEX
        .parse()
        .map_err(|_| anyhow::anyhow!("в сборке нет ключа админа: запусти cargo run --example make_admin"))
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
    #[serde(flatten)]
    state: StateView,
    open_mic: bool,
    noise: audio::Noise,
    volumes: std::collections::HashMap<String, f32>,
    voice: Option<String>,
    input: Option<String>,
    output: Option<String>,
}

#[tauri::command]
async fn get_me(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Me, String> {
    let net = core.net(&app).await?;
    let s = core.settings.lock().unwrap().clone();
    Ok(Me { state: net.state(), open_mic: s.open_mic, noise: s.noise, volumes: s.volumes, voice: net.voice_group(), input: s.input, output: s.output })
}

fn clean_nick(nick: &str) -> Result<String, String> {
    let nick = nick.trim().chars().take(24).collect::<String>();
    if nick.is_empty() {
        return Err("ник не может быть пустым".into());
    }
    Ok(nick)
}

#[tauri::command]
async fn set_nick(app: AppHandle, core: State<'_, Arc<Core>>, nick: String) -> Result<(), String> {
    let nick = clean_nick(&nick)?;
    core.net(&app).await?.set_nick(nick.clone()).map_err(|e| e.to_string())?;
    core.settings.lock().unwrap().nick = nick;
    core.save();
    Ok(())
}

#[tauri::command]
async fn join(app: AppHandle, core: State<'_, Arc<Core>>, nick: String, code: String) -> Result<(), String> {
    let nick = clean_nick(&nick)?;
    core.settings.lock().unwrap().nick = nick.clone();
    core.save();
    core.net(&app).await?.join(nick, &code).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn import_admin(app: AppHandle, core: State<'_, Arc<Core>>, nick: String, code: String, password: String) -> Result<(), String> {
    let nick = clean_nick(&nick)?;
    core.settings.lock().unwrap().nick = nick.clone();
    core.save();
    let net = core.net(&app).await?;
    net.set_nick(nick).map_err(|e| e.to_string())?;
    net.import_admin(&code, &password).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn export_admin(app: AppHandle, core: State<'_, Arc<Core>>, password: String) -> Result<String, String> {
    core.net(&app).await?.export_admin(&password).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn create_invite(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<String, String> {
    core.net(&app).await?.create_invite().map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn list_requests(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Vec<RequestView>, String> {
    Ok(core.net(&app).await?.requests())
}

#[tauri::command]
async fn respond(app: AppHandle, core: State<'_, Arc<Core>>, id: String, accept: bool) -> Result<(), String> {
    core.net(&app).await?.respond(&id, accept).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn list_members(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Vec<MemberView>, String> {
    Ok(core.net(&app).await?.members())
}

#[tauri::command]
async fn revoke(app: AppHandle, core: State<'_, Arc<Core>>, id: String) -> Result<(), String> {
    core.net(&app).await?.revoke(&id).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn send_chat(app: AppHandle, core: State<'_, Arc<Core>>, group: String, text: String) -> Result<ChatView, String> {
    core.net(&app).await?.send_chat(&group, text, vec![]).map_err(|e| e.to_string())
}

fn header(req: &tauri::ipc::Request<'_>, name: &str) -> String {
    let raw = req.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    urlencoding_decode(raw)
}

/// Имена файлов приходят в заголовках закодированными (там только латиница).
fn urlencoding_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Отправить файл или картинку. Тело запроса: сами байты (без JSON, так быстрее).
#[tauri::command]
async fn send_file(app: AppHandle, core: State<'_, Arc<Core>>, request: tauri::ipc::Request<'_>) -> Result<ChatView, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("файл не дошёл".into());
    };
    let group = header(&request, "x-group");
    let name = header(&request, "x-name");
    let mime = header(&request, "x-mime");
    let text = header(&request, "x-text");
    core.net(&app).await?.send_file(&group, text, &name, &mime, bytes).map_err(|e| e.to_string())
}

#[tauri::command]
async fn send_gif(app: AppHandle, core: State<'_, Arc<Core>>, group: String, url: String, name: String) -> Result<ChatView, String> {
    core.net(&app).await?.send_gif(&group, &url, &name).map_err(|e| e.to_string())
}

/// Байты файла для показа (картинка) или сохранения.
#[tauri::command]
async fn get_blob(app: AppHandle, core: State<'_, Arc<Core>>, hash: String, group: String, author: Option<String>) -> Result<tauri::ipc::Response, String> {
    let author = author.and_then(|a| a.parse().ok());
    let bytes = core.net(&app).await?.fetch_blob(&hash, &group, author).await.map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Сохранить файл из чата туда, куда выбрал человек в системном окне.
#[tauri::command]
async fn save_blob(app: AppHandle, core: State<'_, Arc<Core>>, hash: String, group: String, author: Option<String>, path: String) -> Result<(), String> {
    let author = author.and_then(|a| a.parse().ok());
    let bytes = core.net(&app).await?.fetch_blob(&hash, &group, author).await.map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(err)
}

#[tauri::command]
async fn list_messages(app: AppHandle, core: State<'_, Arc<Core>>, group: String) -> Result<Vec<ChatView>, String> {
    Ok(core.net(&app).await?.messages(&group))
}

#[tauri::command]
async fn list_groups(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Vec<GroupView>, String> {
    Ok(core.net(&app).await?.groups())
}

#[tauri::command]
async fn create_group(app: AppHandle, core: State<'_, Arc<Core>>, name: String, members: Vec<String>) -> Result<GroupView, String> {
    core.net(&app).await?.create_group(&name, &members).map_err(|e| e.to_string())
}

#[tauri::command]
async fn add_members(app: AppHandle, core: State<'_, Arc<Core>>, group: String, members: Vec<String>) -> Result<(), String> {
    core.net(&app).await?.add_members(&group, &members).map_err(|e| e.to_string())
}

/// Войти в голос группы (или выйти: group = null).
#[tauri::command]
async fn set_voice_group(app: AppHandle, core: State<'_, Arc<Core>>, group: Option<String>) -> Result<(), String> {
    core.net(&app).await?.set_voice(group.clone()).map_err(|e| e.to_string())?;
    core.settings.lock().unwrap().voice = group;
    core.save();
    Ok(())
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

const THEME_MAX: u64 = 30 * 1024 * 1024;

fn theme_path(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if p.extension().and_then(|e| e.to_str()) != Some("tuman-theme") {
        return Err("файл темы должен называться *.tuman-theme".into());
    }
    Ok(p)
}

/// Сохранить тему в файл, выбранный в системном окне.
#[tauri::command]
fn write_theme_file(path: String, contents: String) -> Result<(), String> {
    if contents.len() as u64 > THEME_MAX {
        return Err("тема слишком большая".into());
    }
    std::fs::write(theme_path(&path)?, contents).map_err(err)
}

#[tauri::command]
fn read_theme_file(path: String) -> Result<String, String> {
    let p = theme_path(&path)?;
    if std::fs::metadata(&p).map_err(err)?.len() > THEME_MAX {
        return Err("файл темы слишком большой".into());
    }
    std::fs::read_to_string(p).map_err(|_| "не удалось прочитать файл темы".to_string())
}

/// Первое окно за запуск показывает заставку, пересозданные (после игры) нет.
#[tauri::command]
fn first_window(core: State<'_, Arc<Core>>) -> bool {
    core.first_window.swap(false, Ordering::Relaxed)
}

#[derive(Serialize)]
struct GameSettings {
    game_mode: bool,
    unload_idle: bool,
    playing: Option<game::Playing>,
}

#[tauri::command]
async fn get_game_settings(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<GameSettings, String> {
    let playing = core.net(&app).await?.playing();
    let s = core.settings.lock().unwrap();
    Ok(GameSettings { game_mode: s.game_mode, unload_idle: s.unload_idle, playing })
}

#[tauri::command]
fn set_game_settings(core: State<'_, Arc<Core>>, game_mode: bool, unload_idle: bool) {
    {
        let mut s = core.settings.lock().unwrap();
        s.game_mode = game_mode;
        s.unload_idle = unload_idle;
    }
    core.save();
}

#[tauri::command]
fn set_noise(core: State<'_, Arc<Core>>, level: audio::Noise) {
    core.audio.set_noise(level);
    core.settings.lock().unwrap().noise = level;
    core.save();
}

#[tauri::command]
fn mic_test(core: State<'_, Arc<Core>>) {
    core.audio.start_mic_test();
}

#[tauri::command]
fn mic_test_state(core: State<'_, Arc<Core>>) -> &'static str {
    core.audio.mic_test_state()
}

/// Громкость друга только для меня: 0..200%.
#[tauri::command]
fn set_volume(core: State<'_, Arc<Core>>, id: String, volume: f32) -> Result<(), String> {
    let key: iroh::PublicKey = id.parse().map_err(|_| "неверный ключ".to_string())?;
    let v = volume.clamp(0.0, 2.0);
    core.audio.set_volume(*key.as_bytes(), v);
    core.settings.lock().unwrap().volumes.insert(id, v);
    core.save();
    Ok(())
}

/// Показать главное окно (из трея). Если его выгрузили, создать заново (меньше секунды).
fn show_main(app: &AppHandle) {
    if let Some(core) = app.try_state::<Arc<Core>>() {
        core.closed_for_game.store(false, Ordering::Relaxed);
        *core.unfocused_since.lock().unwrap() = None;
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let Some(cfg) = app.config().app.windows.iter().find(|w| w.label == "main").cloned() else { return };
    match WebviewWindowBuilder::from_config(app, &cfg).and_then(|b| b.build()) {
        Ok(w) => {
            let _ = w.set_focus();
            eprintln!("[окно] создано заново");
        }
        Err(e) => eprintln!("[окно] не удалось создать: {e}"),
    }
}

/// Выгрузить окно целиком: остаются ядро со звуком и трей. Так в игре почти не тратится память.
fn unload_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.destroy();
        eprintln!("[окно] выгружено, работают ядро и трей");
    }
}

/// Раз в 2 сек: игра, полный экран, долгое отсутствие внимания.
fn start_game_watch(app: AppHandle, core: Arc<Core>, extra: Vec<(String, String)>) {
    std::thread::Builder::new()
        .name("tuman-game".into())
        .spawn(move || {
            let mut det = game::Detector::new(extra);
            let mut last_game: Option<String> = None;
            loop {
                std::thread::sleep(game::POLL);
                let snap = det.snapshot();

                // Автостатус для друзей.
                if snap.game != last_game {
                    last_game = snap.game.clone();
                    let playing = snap.game.clone().map(|name| game::Playing { name, since: net::now_ms() });
                    if let Some(n) = core.net.get() {
                        n.set_playing(playing);
                    }
                }

                let (game_mode, unload_idle) = {
                    let s = core.settings.lock().unwrap();
                    (s.game_mode, s.unload_idle)
                };
                let has_window = app.get_webview_window("main").is_some();
                let unfocused = *core.unfocused_since.lock().unwrap();
                if has_window && game::should_unload(&snap, unfocused, game_mode, unload_idle) {
                    core.closed_for_game.store(game_mode && snap.in_game(), Ordering::Relaxed);
                    let a = app.clone();
                    let _ = app.run_on_main_thread(move || unload_main(&a));
                } else if !has_window && !snap.in_game() && core.closed_for_game.swap(false, Ordering::Relaxed) {
                    // Игра закончилась: вернуть окно, как было.
                    let a = app.clone();
                    let _ = app.run_on_main_thread(move || show_main(&a));
                }
            }
        })
        .expect("не удалось запустить поток игрового режима");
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
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = data_dir(&handle);
            let settings: Settings = std::fs::read(dir.join("settings.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();

            let audio = Audio::new();
            audio.set_open_mic(settings.open_mic);
            audio.set_noise(settings.noise);
            for (id, v) in &settings.volumes {
                if let Ok(k) = id.parse::<iroh::PublicKey>() {
                    audio.set_volume(*k.as_bytes(), *v);
                }
            }
            let core = Arc::new(Core {
                unfocused_since: Mutex::new(None),
                closed_for_game: AtomicBool::new(false),
                first_window: AtomicBool::new(true),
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
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = c.net(&h).await {
                    eprintln!("[net] старт: {e}");
                }
            });

            ptt::start(core_audio);
            start_game_watch(handle.clone(), core.clone(), settings.games_extra.clone());

            setup_tray(&handle)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            let Some(core) = window.app_handle().try_state::<Arc<Core>>() else { return };
            match event {
                // Крестик прячет окно в трей, приложение продолжает работать.
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                    *core.unfocused_since.lock().unwrap() = Some(Instant::now());
                }
                WindowEvent::Focused(true) => *core.unfocused_since.lock().unwrap() = None,
                WindowEvent::Focused(false) => {
                    let mut u = core.unfocused_since.lock().unwrap();
                    if u.is_none() {
                        *u = Some(Instant::now());
                    }
                }
                WindowEvent::Destroyed => *core.unfocused_since.lock().unwrap() = None,
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_me,
            set_nick,
            join,
            import_admin,
            export_admin,
            create_invite,
            list_requests,
            respond,
            list_members,
            revoke,
            write_theme_file,
            set_noise,
            first_window,
            get_game_settings,
            set_game_settings,
            mic_test,
            mic_test_state,
            set_volume,
            read_theme_file,
            send_chat,
            list_messages,
            send_file,
            send_gif,
            get_blob,
            save_blob,
            list_groups,
            create_group,
            add_members,
            set_voice_group,
            list_devices,
            set_devices,
            set_voice
        ])
        .build(tauri::generate_context!())
        .expect("не удалось запустить Туман")
        .run(|_app, event| {
            // Окно выгружено, но Туман должен жить в трее: не выходим, пока не нажали «Выйти».
            if let RunEvent::ExitRequested { api, code: None, .. } = event {
                api.prevent_exit();
            }
        });
}
