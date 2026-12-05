mod admin_pub;
pub mod audio;
pub mod auth;
pub mod blobs;
pub mod chat;
pub mod faceit;
pub mod game;
pub mod gifs;
pub mod net;
pub mod keys;
pub mod logs;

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
    /// Режим задержки: минимальная (как TeamSpeak), обычная, устойчивая
    #[serde(default)]
    latency: audio::Latency,
    /// Автогромкость микрофона и звуки событий
    #[serde(default = "yes")]
    agc: bool,
    #[serde(default = "yes")]
    cues: bool,
    /// Свои клавиши: говорить, микрофон, звук, клип, призыв
    #[serde(default)]
    binds: keys::Binds,
    /// Свои звуки событий: событие → расширение файла в папке cues
    #[serde(default)]
    cue_files: std::collections::HashMap<String, String>,
    /// Громкость друзей для меня: ключ компа → 0.0..2.0
    #[serde(default)]
    volumes: std::collections::HashMap<String, f32>,
    /// В голосе какой группы быть при запуске. По умолчанию «Общий».
    #[serde(default = "default_voice")]
    voice: Option<String>,
    /// Игровой режим: в игре окно закрывается целиком
    #[serde(default = "yes")]
    game_mode: bool,
    /// Выгружать окно из памяти, если Туман 60 сек свёрнут в трей
    #[serde(default = "yes")]
    unload_idle: bool,
    /// Крестик: true = свернуть в трей, false = закрыть Туман совсем
    #[serde(default = "yes")]
    close_to_tray: bool,
    /// Подсказку «Туман в трее» уже показали
    #[serde(default)]
    tray_hint_shown: bool,
    /// Свои игры: имя процесса → название
    #[serde(default)]
    games_extra: Vec<(String, String)>,
    /// Длина клипа, сек: 15, 30 или 60
    #[serde(default = "default_clip")]
    clip_secs: u32,
    /// Оверлей «кто говорит» поверх игры
    #[serde(default)]
    overlay: bool,
    /// Объёмный звук и позиции друзей (0..8)
    #[serde(default)]
    spatial: bool,
    #[serde(default)]
    positions: std::collections::HashMap<String, u8>,
    /// Саундборд
    #[serde(default)]
    sounds: Vec<SoundCfg>,
    #[serde(default = "default_board_volume")]
    board_volume: f32,
    /// Мой ник на FACEIT и последний замер (для «+25 за матч»)
    #[serde(default)]
    faceit_nick: String,
    #[serde(default)]
    faceit_last: Option<faceit::FaceitStats>,
}

#[derive(Serialize, Deserialize, Clone)]
struct SoundCfg {
    id: String,
    name: String,
    ext: String,
    key: Option<String>,
}

fn default_clip() -> u32 {
    30
}
fn default_board_volume() -> f32 {
    0.8
}

fn yes() -> bool {
    true
}

fn default_voice() -> Option<String> {
    Some(chat::GENERAL.into())
}

struct Core {
    keys: keys::Bindings,
    faceit_at: Mutex<Option<Instant>>,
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
                    match name {
                        "summon" => open_summon_window(&h, &payload),
                        "bug-report" => {
                            save_bug_report(&h, &payload);
                            return;
                        }
                        "summon-reply" => {
                            let nick = payload["nick"].as_str().unwrap_or("?");
                            let text = if payload["yes"].as_bool() == Some(true) { format!("{nick}: да, захожу") } else { format!("{nick}: не сейчас") };
                            notify_if_hidden(&h, "Ответ на призыв", &text);
                            let _ = h.emit("toast", text);
                        }
                        _ => {}
                    }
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
    latency: audio::Latency,
    agc: bool,
    cues: bool,
    volumes: std::collections::HashMap<String, f32>,
    voice: Option<String>,
    muted: bool,
    deafened: bool,
    input: Option<String>,
    output: Option<String>,
}

#[tauri::command]
async fn get_me(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Me, String> {
    let net = core.net(&app).await?;
    let s = core.settings.lock().unwrap().clone();
    Ok(Me { state: net.state(), open_mic: s.open_mic, noise: s.noise, latency: s.latency, agc: s.agc, cues: s.cues, volumes: s.volumes, voice: net.voice_group(), muted: core.audio.is_muted(), deafened: core.audio.is_deafened(), input: s.input, output: s.output })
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
    if core.audio.is_muted() != muted {
        core.audio.cue(if muted { audio::Cue::Mute } else { audio::Cue::Unmute });
    }
    if core.audio.is_deafened() != deafened {
        core.audio.cue(if deafened { audio::Cue::Deafen } else { audio::Cue::Undeafen });
    }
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

/// Закрыть Туман совсем (голос, трей, всё).
#[tauri::command]
fn exit_app(app: AppHandle) {
    app.exit(0);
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
    close_to_tray: bool,
    playing: Option<game::Playing>,
}

#[tauri::command]
async fn get_game_settings(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<GameSettings, String> {
    let playing = core.net(&app).await?.playing();
    let s = core.settings.lock().unwrap();
    Ok(GameSettings { game_mode: s.game_mode, unload_idle: s.unload_idle, close_to_tray: s.close_to_tray, playing })
}

#[tauri::command]
fn set_game_settings(core: State<'_, Arc<Core>>, game_mode: bool, unload_idle: bool, close_to_tray: bool) {
    {
        let mut s = core.settings.lock().unwrap();
        s.game_mode = game_mode;
        s.unload_idle = unload_idle;
        s.close_to_tray = close_to_tray;
    }
    core.save();
}

#[tauri::command]
fn set_noise(core: State<'_, Arc<Core>>, level: audio::Noise) {
    core.audio.set_noise(level);
    core.settings.lock().unwrap().noise = level;
    core.save();
}

/// «Сообщить о баге»: комментарий + журнал за сегодня и вчера уходят админу.
#[tauri::command]
async fn report_bug(app: AppHandle, core: State<'_, Arc<Core>>, text: String) -> Result<usize, String> {
    crate::tlog!("[баг] отправляю отчёт: {}", text.chars().take(200).collect::<String>());
    let log = logs::tail(500_000);
    core.net(&app).await?.report_bug(&text, log).map_err(|e| e.to_string())
}

#[tauri::command]
fn mic_level(core: State<'_, Arc<Core>>) -> f32 {
    core.audio.mic_level()
}

#[tauri::command]
fn set_voice_extras(core: State<'_, Arc<Core>>, agc: bool, cues: bool) {
    core.audio.set_agc(agc);
    core.audio.set_cues(cues);
    let mut s = core.settings.lock().unwrap();
    s.agc = agc;
    s.cues = cues;
    drop(s);
    core.save();
}

#[tauri::command]
fn set_latency(core: State<'_, Arc<Core>>, mode: audio::Latency) {
    core.audio.set_latency(mode);
    core.settings.lock().unwrap().latency = mode;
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

// ---------- Шаг 11: клипы, призыв, оверлей, саундборд, объёмный звук ----------

/// Админу пришёл отчёт о баге: сохранить в Загрузки/Туман/Баги и показать уведомление.
fn save_bug_report(app: &AppHandle, p: &serde_json::Value) {
    let nick: String = p["nick"].as_str().unwrap_or("кто-то").chars().filter(|c| c.is_alphanumeric() || *c == ' ').take(24).collect();
    let dir = app.path().download_dir().unwrap_or_else(|_| PathBuf::from(".")).join("Туман").join("Баги");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{} {}.txt", nick, chrono::Local::now().format("%d-%m %H-%M")));
    let body = format!("От: {nick}\nКомментарий: {}\n\n{}", p["text"].as_str().unwrap_or(""), p["log"].as_str().unwrap_or(""));
    let text = match std::fs::write(&path, body) {
        Ok(_) => format!("{nick} прислал отчёт о баге: {}", path.display()),
        Err(e) => format!("Отчёт от {nick} не сохранился: {e}"),
    };
    crate::tlog!("[баг] {text}");
    let _ = app.emit("toast", text.clone());
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title("Отчёт о баге").body(text).show();
}

/// Системное уведомление, если окна Тумана сейчас не видно (например, идёт игра).
fn notify_if_hidden(app: &AppHandle, title: &str, body: &str) {
    let visible = app.get_webview_window("main").and_then(|w| w.is_visible().ok()).unwrap_or(false);
    if !visible {
        use tauri_plugin_notification::NotificationExt;
        let _ = app.notification().builder().title(title).body(body).show();
    }
}

/// Маленькое окно призыва: прозрачное, без рамки, поверх всего, справа сверху. Само закроется через 30 сек.
fn open_summon_window(app: &AppHandle, payload: &serde_json::Value) {
    let id: String = payload["id"].as_str().unwrap_or("x").chars().filter(|c| c.is_ascii_alphanumeric()).take(32).collect();
    let data = data_encoding::BASE64URL_NOPAD.encode(payload.to_string().as_bytes());
    let nick = payload["nick"].as_str().unwrap_or("?").to_string();
    let game = payload["game"].as_str().map(|g| format!(" в {g}")).unwrap_or_default();
    // В эксклюзивном полноэкранном режиме окна поверх игры не видны: дублируем уведомлением.
    {
        use tauri_plugin_notification::NotificationExt;
        let in_game = app.try_state::<Arc<Core>>().and_then(|c| c.net.get().and_then(|n| n.playing())).is_some();
        if in_game {
            let _ = app.notification().builder().title("Зайди, заебал").body(format!("{nick} зовёт{game}")).show();
        }
    }
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        let (w, h) = (380.0, 190.0);
        let (x, y) = a
            .primary_monitor()
            .ok()
            .flatten()
            .map(|m| {
                let s = m.scale_factor();
                (m.size().width as f64 / s - w - 20.0, 20.0)
            })
            .unwrap_or((40.0, 40.0));
        let url = tauri::WebviewUrl::App(format!("index.html?view=summon&d={data}").into());
        let r = WebviewWindowBuilder::new(&a, format!("summon-{id}"), url)
            .title("Призыв")
            .inner_size(w, h)
            .position(x, y)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .shadow(false)
            .focused(false)
            .build();
        if let Err(e) = r {
            crate::tlog!("[призыв] окно: {e}");
        }
    });
}

/// Оверлей «кто говорит»: прозрачный, поверх всего, слева сверху, клики проходят насквозь.
fn set_overlay(app: &AppHandle, on: bool) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        let existing = a.get_webview_window("overlay");
        match (on, existing) {
            (true, None) => {
                let url = tauri::WebviewUrl::App("index.html?view=overlay".into());
                match WebviewWindowBuilder::new(&a, "overlay", url)
                    .title("Кто говорит")
                    .inner_size(260.0, 320.0)
                    .position(16.0, 16.0)
                    .decorations(false)
                    .transparent(true)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .resizable(false)
                    .shadow(false)
                    .focused(false)
                    .build()
                {
                    Ok(w) => {
                        let _ = w.set_ignore_cursor_events(true);
                    }
                    Err(e) => crate::tlog!("[оверлей] {e}"),
                }
            }
            (false, Some(w)) => {
                let _ = w.destroy();
            }
            _ => {}
        }
    });
}

fn clip_path(app: &AppHandle) -> PathBuf {
    let base = app.path().video_dir().unwrap_or_else(|_| PathBuf::from("."));
    let dir = base.join("Туман").join("Клипы");
    let name = chrono::Local::now().format("%d-%m %H-%M").to_string();
    let mut p = dir.join(format!("{name}.ogg"));
    let mut i = 2;
    while p.exists() {
        p = dir.join(format!("{name} ({i}).ogg"));
        i += 1;
    }
    p
}

fn save_clip_now(app: &AppHandle, core: &Core) {
    let path = clip_path(app);
    let (title, text) = match core.audio.save_clip(&path) {
        Ok(secs) => ("Клип сохранён", format!("{:.0} сек: {}", secs, path.display())),
        Err(e) => ("Клип не сохранён", e.to_string()),
    };
    let _ = app.emit("toast", format!("{title}. {text}"));
    notify_if_hidden(app, title, &text);
}

fn summon_now(app: &AppHandle, core: &Core) {
    let Some(net) = core.net.get() else { return };
    let group = net.voice_group().unwrap_or_else(|| chat::GENERAL.into());
    let text = match net.summon(&group) {
        Ok(0) => "Сейчас некого звать: никого нет в сети".to_string(),
        Ok(n) => format!("Позвал {n} чел."),
        Err(e) => e.to_string(),
    };
    let _ = app.emit("toast", text.clone());
    notify_if_hidden(app, "Призыв", &text);
}

fn sound_file(core: &Core, s: &SoundCfg) -> PathBuf {
    core.data_dir.join("sounds").join(format!("{}.{}", s.id, s.ext))
}

fn play_sound_now(core: &Core, id: &str) -> Result<(), String> {
    let s = core.settings.lock().unwrap().sounds.iter().find(|s| s.id == id).cloned().ok_or("нет такого звука")?;
    let bytes = std::fs::read(sound_file(core, &s)).map_err(err)?;
    let pcm = audio::decode_sound(bytes, &s.ext).map_err(|e| e.to_string())?;
    core.audio.play_board(&pcm);
    Ok(())
}

/// Обновить свою статистику FACEIT: при запуске и после выхода из CS2, не чаще раза в 2 минуты.
fn refresh_faceit(core: Arc<Core>, force: bool) {
    std::thread::spawn(move || {
        {
            let mut at = core.faceit_at.lock().unwrap();
            if !force && at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(120)) {
                return;
            }
            *at = Some(Instant::now());
        }
        let Some(net) = core.net.get() else { return };
        let (nick, prev) = {
            let s = core.settings.lock().unwrap();
            (s.faceit_nick.clone(), s.faceit_last.clone())
        };
        if nick.is_empty() {
            net.set_faceit(None);
            return;
        }
        // Пока свежего замера нет, друзья видят прошлый.
        if prev.is_some() {
            net.set_faceit(prev.clone());
        }
        let Some(key) = net.faceit_key() else { return };
        match faceit::fetch(&key, &nick, prev.as_ref(), net::now_ms()) {
            Ok(stats) => {
                core.settings.lock().unwrap().faceit_last = Some(stats.clone());
                core.save();
                net.set_faceit(Some(stats));
            }
            Err(e) => crate::tlog!("[faceit] {e:#}"),
        }
    });
}

#[derive(Serialize)]
struct FaceitView {
    nick: String,
    key_set: bool,
    stats: Option<faceit::FaceitStats>,
}

#[tauri::command]
async fn get_faceit(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<FaceitView, String> {
    let key_set = core.net(&app).await?.faceit_key().is_some();
    let s = core.settings.lock().unwrap();
    Ok(FaceitView { nick: s.faceit_nick.clone(), key_set, stats: s.faceit_last.clone() })
}

#[tauri::command]
fn set_faceit_nick(core: State<'_, Arc<Core>>, nick: String) -> Result<(), String> {
    let nick = nick.trim().to_string();
    if !nick.is_empty() && !faceit::valid_nick(&nick) {
        return Err("ник FACEIT: только латиница, цифры, _ и -".into());
    }
    {
        let mut s = core.settings.lock().unwrap();
        if s.faceit_nick != nick {
            s.faceit_last = None;
        }
        s.faceit_nick = nick;
    }
    core.save();
    refresh_faceit(core.inner().clone(), true);
    Ok(())
}

// ---------- Прикол ----------

/// Админ загружает файл прикола. Тело: байты, тип в заголовке x-mime.
#[tauri::command]
async fn put_prank_file(app: AppHandle, core: State<'_, Arc<Core>>, request: tauri::ipc::Request<'_>) -> Result<auth::FileRef, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("файл не дошёл".into()) };
    let mime = header(&request, "x-mime");
    if !(mime.starts_with("image/") || mime.starts_with("video/") || mime.starts_with("audio/")) {
        return Err("подходят картинки, гифки, видео и звук".into());
    }
    core.net(&app).await?.put_prank_file(bytes, &mime).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_prank(
    app: AppHandle,
    core: State<'_, Arc<Core>>,
    target: String,
    wallpaper: Option<auth::FileRef>,
    screamer: Option<auth::FileRef>,
    sound: Option<auth::FileRef>,
    auto_remove: bool,
) -> Result<(), String> {
    core.net(&app).await?.set_prank(&target, wallpaper, screamer, sound, auto_remove).map_err(|e| e.to_string())
}

#[tauri::command]
async fn clear_prank(app: AppHandle, core: State<'_, Arc<Core>>, target: String) -> Result<(), String> {
    core.net(&app).await?.clear_prank(&target).map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_pranks(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Vec<serde_json::Value>, String> {
    Ok(core.net(&app).await?.pranks_view())
}

#[tauri::command]
async fn get_my_prank(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<Option<auth::Prank>, String> {
    Ok(core.net(&app).await?.my_prank())
}

#[tauri::command]
async fn prank_file(app: AppHandle, core: State<'_, Arc<Core>>, hash: String) -> Result<tauri::ipc::Response, String> {
    let bytes = core.net(&app).await?.prank_file(&hash).ok_or("нет файла")?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
async fn prank_fired(app: AppHandle, core: State<'_, Arc<Core>>) -> Result<(), String> {
    core.net(&app).await?.prank_fired();
    Ok(())
}

/// Поиск гифок. Ключ Tenor общий, его вписывает админ.
#[tauri::command]
async fn gif_search(app: AppHandle, core: State<'_, Arc<Core>>, q: String) -> Result<Vec<gifs::Gif>, String> {
    let net = core.net(&app).await?;
    let key = net.gif_key().ok_or_else(|| "NO_KEY".to_string())?;
    tauri::async_runtime::spawn_blocking(move || gifs::search(&key, &q))
        .await
        .map_err(err)?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_gif_key(app: AppHandle, core: State<'_, Arc<Core>>, key: String) -> Result<(), String> {
    core.net(&app).await?.set_gif_key(&key).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_faceit_key(app: AppHandle, core: State<'_, Arc<Core>>, key: String) -> Result<(), String> {
    core.net(&app).await?.set_faceit_key(&key).map_err(|e| e.to_string())?;
    refresh_faceit(core.inner().clone(), true);
    Ok(())
}

fn refresh_keys(core: &Core) {
    let s = core.settings.lock().unwrap();
    let mut list = s.binds.list();
    for snd in &s.sounds {
        if let Some(k) = &snd.key {
            if !s.binds.uses(k) {
                list.push((k.clone(), keys::Action::Sound(snd.id.clone())));
            }
        }
    }
    *core.keys.write().unwrap() = list;
}

/// Микрофон или звук переключили клавишей: звук-подсказка и обновить кнопки в окне.
fn toggle_voice(app: &AppHandle, core: &Core, deafen: bool) {
    if deafen {
        let on = !core.audio.is_deafened();
        core.audio.set_deafened(on);
        core.audio.cue(if on { audio::Cue::Deafen } else { audio::Cue::Undeafen });
    } else {
        let on = !core.audio.is_muted();
        core.audio.set_muted(on);
        core.audio.cue(if on { audio::Cue::Mute } else { audio::Cue::Unmute });
    }
    let _ = app.emit(
        "voice-state",
        serde_json::json!({ "muted": core.audio.is_muted(), "deafened": core.audio.is_deafened() }),
    );
}

fn cue_path(core: &Core, id: &str, ext: &str) -> PathBuf {
    core.data_dir.join("cues").join(format!("{id}.{ext}"))
}

fn load_custom_cues(core: &Core) {
    let files = core.settings.lock().unwrap().cue_files.clone();
    for (id, ext) in files {
        let Some(c) = audio::Cue::from_id(&id) else { continue };
        if let Ok(bytes) = std::fs::read(cue_path(core, &id, &ext)) {
            if let Ok(pcm) = audio::decode_sound(bytes, &ext) {
                core.audio.set_custom_cue(c, Some(pcm));
            }
        }
    }
}

#[derive(Serialize)]
struct BindsView {
    binds: keys::Binds,
    keys: Vec<&'static str>,
    cue_files: Vec<String>,
}

#[tauri::command]
fn get_binds(core: State<'_, Arc<Core>>) -> BindsView {
    let s = core.settings.lock().unwrap();
    BindsView { binds: s.binds.clone(), keys: keys::ACTION_KEYS.to_vec(), cue_files: s.cue_files.keys().cloned().collect() }
}

/// Переназначить клавиши. Звук, у которого была та же клавиша, её теряет.
#[tauri::command]
fn set_binds(core: State<'_, Arc<Core>>, binds: keys::Binds) -> keys::Binds {
    let b = binds.sanitize();
    {
        let mut s = core.settings.lock().unwrap();
        for snd in s.sounds.iter_mut() {
            if snd.key.as_deref().is_some_and(|k| b.uses(k)) {
                snd.key = None;
            }
        }
        s.binds = b.clone();
    }
    core.save();
    refresh_keys(&core);
    b
}

/// Свой звук для события. Тело: файл (mp3/wav/ogg до 5 сек), имя в заголовке x-name.
#[tauri::command]
fn set_cue_file(core: State<'_, Arc<Core>>, request: tauri::ipc::Request<'_>) -> Result<(), String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("файл не дошёл".into()) };
    let id = header(&request, "x-cue");
    let c = audio::Cue::from_id(&id).ok_or("нет такого события")?;
    let name = header(&request, "x-name");
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    if !["mp3", "wav", "ogg"].contains(&ext.as_str()) {
        return Err("подходят только mp3, wav и ogg".into());
    }
    let pcm = audio::decode_sound(bytes.clone(), &ext).map_err(|e| e.to_string())?;
    let dir = core.data_dir.join("cues");
    std::fs::create_dir_all(&dir).map_err(err)?;
    if let Some(old) = core.settings.lock().unwrap().cue_files.get(&id) {
        let _ = std::fs::remove_file(cue_path(&core, &id, old));
    }
    std::fs::write(cue_path(&core, &id, &ext), bytes).map_err(err)?;
    core.audio.set_custom_cue(c, Some(pcm));
    core.settings.lock().unwrap().cue_files.insert(id, ext);
    core.save();
    Ok(())
}

#[tauri::command]
fn clear_cue_file(core: State<'_, Arc<Core>>, id: String) {
    let Some(c) = audio::Cue::from_id(&id) else { return };
    core.audio.set_custom_cue(c, None);
    if let Some(ext) = core.settings.lock().unwrap().cue_files.remove(&id) {
        let _ = std::fs::remove_file(cue_path(&core, &id, &ext));
    }
    core.save();
}

#[tauri::command]
fn test_cue(core: State<'_, Arc<Core>>, id: String) {
    if let Some(c) = audio::Cue::from_id(&id) {
        core.audio.cue(c);
    }
}

#[derive(Serialize)]
struct Extras {
    clip_secs: u32,
    overlay: bool,
    spatial: bool,
    positions: std::collections::HashMap<String, u8>,
    board_volume: f32,
    sounds: Vec<SoundView>,
    sound_keys: Vec<&'static str>,
}

#[derive(Serialize)]
struct SoundView {
    id: String,
    name: String,
    key: Option<String>,
}

#[tauri::command]
fn get_extras(core: State<'_, Arc<Core>>) -> Extras {
    let s = core.settings.lock().unwrap();
    Extras {
        clip_secs: s.clip_secs,
        overlay: s.overlay,
        spatial: s.spatial,
        positions: s.positions.clone(),
        board_volume: s.board_volume,
        sounds: s.sounds.iter().map(|x| SoundView { id: x.id.clone(), name: x.name.clone(), key: x.key.clone() }).collect(),
        sound_keys: keys::SOUND_KEYS.to_vec(),
    }
}

#[tauri::command]
fn set_extras(app: AppHandle, core: State<'_, Arc<Core>>, clip_secs: u32, overlay: bool, spatial: bool, board_volume: f32) {
    let clip_secs = if [15, 30, 60].contains(&clip_secs) { clip_secs } else { 30 };
    {
        let mut s = core.settings.lock().unwrap();
        s.clip_secs = clip_secs;
        s.overlay = overlay;
        s.spatial = spatial;
        s.board_volume = board_volume.clamp(0.0, 1.5);
    }
    core.save();
    core.audio.set_clip_seconds(clip_secs);
    core.audio.set_spatial(spatial);
    core.audio.set_board_gain(board_volume);
    set_overlay(&app, overlay);
}

/// Где звучит друг в объёмном звуке: 0..7 по кругу, 255 = по центру.
#[tauri::command]
fn set_position(core: State<'_, Arc<Core>>, id: String, pos: u8) -> Result<(), String> {
    let key: iroh::PublicKey = id.parse().map_err(|_| "неверный ключ".to_string())?;
    core.audio.set_position(*key.as_bytes(), pos);
    core.settings.lock().unwrap().positions.insert(id, if pos < 8 { pos } else { audio::NO_POSITION });
    core.save();
    Ok(())
}

#[tauri::command]
fn save_clip(app: AppHandle, core: State<'_, Arc<Core>>) {
    save_clip_now(&app, &core);
}

#[tauri::command]
fn summon(app: AppHandle, core: State<'_, Arc<Core>>) {
    summon_now(&app, &core);
}

#[tauri::command]
async fn summon_reply(app: AppHandle, core: State<'_, Arc<Core>>, to: String, id: String, yes: bool) -> Result<(), String> {
    core.net(&app).await?.summon_reply(&to, &id, yes).map_err(|e| e.to_string())
}

/// Добавить звук в саундборд. Тело: байты файла; имя в заголовке.
#[tauri::command]
fn add_sound(core: State<'_, Arc<Core>>, request: tauri::ipc::Request<'_>) -> Result<SoundView, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("файл не дошёл".into()) };
    if core.settings.lock().unwrap().sounds.len() >= 12 {
        return Err("звуков уже 12, удали какой-нибудь".into());
    }
    if bytes.len() > 5 * 1024 * 1024 {
        return Err("файл слишком большой".into());
    }
    let name = header(&request, "x-name");
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    if !["mp3", "wav", "ogg"].contains(&ext.as_str()) {
        return Err("подходят только mp3, wav и ogg".into());
    }
    // Проверяем сразу: читается ли и не длиннее ли 5 секунд.
    audio::decode_sound(bytes.clone(), &ext).map_err(|e| e.to_string())?;
    let id = chat::random_id();
    let dir = core.data_dir.join("sounds");
    std::fs::create_dir_all(&dir).map_err(err)?;
    std::fs::write(dir.join(format!("{id}.{ext}")), bytes).map_err(err)?;
    let title: String = name.rsplit_once('.').map(|x| x.0).unwrap_or(&name).chars().take(24).collect();
    let s = SoundCfg { id: id.clone(), name: title.clone(), ext, key: None };
    core.settings.lock().unwrap().sounds.push(s);
    core.save();
    Ok(SoundView { id, name: title, key: None })
}

#[tauri::command]
fn remove_sound(core: State<'_, Arc<Core>>, id: String) {
    let removed = {
        let mut s = core.settings.lock().unwrap();
        let pos = s.sounds.iter().position(|x| x.id == id);
        pos.map(|i| s.sounds.remove(i))
    };
    if let Some(snd) = removed {
        let _ = std::fs::remove_file(sound_file(&core, &snd));
    }
    core.save();
    refresh_keys(&core);
}

#[tauri::command]
fn set_sound_key(core: State<'_, Arc<Core>>, id: String, key: Option<String>) -> Result<(), String> {
    if let Some(k) = &key {
        if !keys::SOUND_KEYS.contains(&k.as_str()) {
            return Err("эту клавишу назначить нельзя".into());
        }
        if core.settings.lock().unwrap().binds.uses(k) {
            return Err(format!("{k} уже занята другим действием в «Горячих клавишах»"));
        }
    }
    {
        let mut s = core.settings.lock().unwrap();
        // Одна клавиша = один звук.
        for x in s.sounds.iter_mut() {
            if x.key == key && key.is_some() {
                x.key = None;
            }
        }
        if let Some(x) = s.sounds.iter_mut().find(|x| x.id == id) {
            x.key = key;
        }
    }
    core.save();
    refresh_keys(&core);
    Ok(())
}

#[tauri::command]
fn play_sound(core: State<'_, Arc<Core>>, id: String) -> Result<(), String> {
    play_sound_now(&core, &id)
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
            crate::tlog!("[окно] создано заново");
        }
        Err(e) => crate::tlog!("[окно] не удалось создать: {e}"),
    }
}

/// Выгрузить окно целиком: остаются ядро со звуком и трей. Так в игре почти не тратится память.
fn unload_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.destroy();
        crate::tlog!("[окно] выгружено, работают ядро и трей");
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
                    // Вышел из CS2: матч, скорее всего, закончился, обновляем FACEIT.
                    if last_game.as_deref() == Some("CS2") {
                        refresh_faceit(core.clone(), false);
                    }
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
    let mut builder = tauri::Builder::default();
    // Только одна копия Тумана: повторный запуск открывает уже работающий.
    // (Кроме проверочного второго профиля TUMAN_PROFILE.)
    if std::env::var("TUMAN_PROFILE").map(|p| p.is_empty()).unwrap_or(true) {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)));
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = data_dir(&handle);
            logs::init(&dir);
            crate::tlog!("[старт] Туман {}", app.package_info().version);
            let settings: Settings = std::fs::read(dir.join("settings.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();

            let audio = Audio::new();
            audio.set_open_mic(settings.open_mic);
            audio.set_noise(settings.noise);
            audio.set_latency(settings.latency);
            audio.set_agc(settings.agc);
            audio.set_cues(settings.cues);
            for (id, v) in &settings.volumes {
                if let Ok(k) = id.parse::<iroh::PublicKey>() {
                    audio.set_volume(*k.as_bytes(), *v);
                }
            }
            let core = Arc::new(Core {
                keys: Arc::new(std::sync::RwLock::new(keys::default_bindings())),
                faceit_at: Mutex::new(None),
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
                    crate::tlog!("[audio] старт: {e:#}");
                }
            });
            let h = handle.clone();
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = c.net(&h).await {
                    crate::tlog!("[net] старт: {e}");
                    return;
                }
                // Пусть сеть сперва найдёт друзей и получит ключ FACEIT от админа.
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                refresh_faceit(c, true);
            });

            // Шаг 11: настройки звука и оверлея из прошлого запуска.
            core.audio.set_clip_seconds(settings.clip_secs);
            core.audio.set_spatial(settings.spatial);
            core.audio.set_board_gain(settings.board_volume);
            for (id, pos) in &settings.positions {
                if let Ok(k) = id.parse::<iroh::PublicKey>() {
                    core.audio.set_position(*k.as_bytes(), *pos);
                }
            }
            if settings.overlay {
                set_overlay(&handle, true);
            }
            refresh_keys(&core);
            load_custom_cues(&core);
            let (h2, c2) = (handle.clone(), core.clone());
            keys::start(
                core_audio,
                core.keys.clone(),
                Arc::new(move |action| match action {
                    keys::Action::Clip => save_clip_now(&h2, &c2),
                    keys::Action::Summon => summon_now(&h2, &c2),
                    keys::Action::Sound(id) => {
                        let _ = play_sound_now(&c2, &id);
                    }
                    keys::Action::Mute => toggle_voice(&h2, &c2, false),
                    keys::Action::Deafen => toggle_voice(&h2, &c2, true),
                    keys::Action::Ptt => {}
                }),
            );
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
                // Крестик: свернуть в трей (по умолчанию) или закрыть совсем, как выбрано в настройках.
                WindowEvent::CloseRequested { api, .. } => {
                    let (to_tray, first) = {
                        let mut s = core.settings.lock().unwrap();
                        let first = !s.tray_hint_shown;
                        s.tray_hint_shown = true;
                        (s.close_to_tray, first)
                    };
                    if !to_tray {
                        window.app_handle().exit(0);
                        return;
                    }
                    api.prevent_close();
                    let _ = window.hide();
                    // Отсчёт «свёрнут в трей»: через минуту окно выгрузится из памяти.
                    *core.unfocused_since.lock().unwrap() = Some(Instant::now());
                    if first {
                        core.save();
                        use tauri_plugin_notification::NotificationExt;
                        let _ = window
                            .app_handle()
                            .notification()
                            .builder()
                            .title("Туман свернулся в трей")
                            .body("Голос работает. Открыть: значок Тумана у часов. Закрыть совсем: правый клик по значку, «Выйти».")
                            .show();
                    }
                }
                WindowEvent::Focused(true) => *core.unfocused_since.lock().unwrap() = None,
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
            exit_app,
            get_game_settings,
            set_game_settings,
            mic_test,
            set_latency,
            report_bug,
            mic_level,
            set_voice_extras,
            get_binds,
            set_binds,
            set_cue_file,
            clear_cue_file,
            test_cue,
            mic_test_state,
            set_volume,
            get_extras,
            set_extras,
            set_position,
            save_clip,
            summon,
            summon_reply,
            add_sound,
            remove_sound,
            set_sound_key,
            play_sound,
            get_faceit,
            set_faceit_nick,
            set_faceit_key,
            gif_search,
            put_prank_file,
            set_prank,
            clear_prank,
            list_pranks,
            get_my_prank,
            prank_file,
            prank_fired,
            set_gif_key,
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
