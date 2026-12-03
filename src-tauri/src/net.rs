//! Сеть: iroh endpoint, доступ по пропускам, чат и голос между участниками.
//!
//! Протокол одного соединения (ALPN `tuman/1`):
//! - один двунаправленный поток для управления: кадры `u32 длина + JSON` (`Ctrl`);
//! - QUIC datagram для голоса: `u32 номер пакета (BE) + пакет Opus`.
//!
//! Первое сообщение в соединении решает всё:
//! - `Hello{cert}`: «я участник, вот мой пропуск». Пропуск проверяется подписью админа,
//!   ключ в пропуске должен совпасть с ключом соединения, отзыв не должен существовать.
//! - `Join{nick, token}`: «хочу войти по коду». Принимает только комп с ключом админа.
//!
//! Всё остальное: соединение сразу закрывается.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use bytes::Bytes;
use iroh::{
    endpoint::{presets, Connection, RecvStream, SendStream},
    Endpoint, EndpointAddr, EndpointId, PublicKey, SecretKey,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Notify};

use crate::{
    audio::Audio,
    auth::{self, Cert, Invites, Revocation, Roster, SignedCert, SignedRevocation},
};

const ALPN: &[u8] = b"tuman/1";
const MAX_FRAME: usize = 1024 * 1024;
/// Как часто пытаться подключиться к участникам, которых сейчас нет в сети.
const REDIAL_EVERY: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Ctrl {
    Hello { cert: SignedCert },
    Join { nick: String, token: [u8; 6] },
    JoinPending,
    JoinAccepted { cert: SignedCert, roster: Roster },
    JoinDenied { reason: String },
    Roster { roster: Roster },
    Chat { text: String, ts: u64 },
}

/// Куда сеть сообщает о событиях (в приложении это окно, в тесте просто список).
pub type EventSink = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

#[derive(Serialize, Clone)]
pub struct PeerView {
    pub id: String,
    pub nick: String,
    pub speaking: bool,
    pub ping_ms: Option<u32>,
    pub relay: bool,
}

#[derive(Serialize, Clone)]
pub struct ChatView {
    pub from: String,
    pub nick: String,
    pub text: String,
    pub ts: u64,
    pub mine: bool,
}

#[derive(Serialize, Clone)]
pub struct MemberView {
    pub id: String,
    pub nick: String,
    pub admin: bool,
    pub online: bool,
    pub me: bool,
}

#[derive(Serialize, Clone)]
pub struct RequestView {
    pub id: String,
    pub nick: String,
    pub key: String,
    pub at: u64,
}

/// Состояние для интерфейса: кто я и пустили ли меня.
#[derive(Serialize, Clone)]
pub struct StateView {
    pub id: String,
    pub nick: String,
    pub member: bool,
    pub admin: bool,
    /// "" | "sending" | "pending" | "denied: причина"
    pub join: String,
}

struct Peer {
    nick: String,
    conn: Connection,
    ctrl: mpsc::UnboundedSender<Ctrl>,
}

struct Request {
    nick: String,
    token: [u8; 6],
    at: u64,
    ctrl: mpsc::UnboundedSender<Ctrl>,
    conn: Connection,
}

pub struct Net {
    endpoint: Endpoint,
    dir: PathBuf,
    admin_pub: PublicKey,
    admin_key: RwLock<Option<SecretKey>>,
    roster: RwLock<Roster>,
    invites: Mutex<Invites>,
    requests: Mutex<HashMap<EndpointId, Request>>,
    peers: RwLock<HashMap<EndpointId, Peer>>,
    dialing: Mutex<HashSet<EndpointId>>,
    contacts: RwLock<Vec<PublicKey>>,
    join: RwLock<String>,
    local_nick: RwLock<String>,
    redial: Notify,
    audio: Arc<Audio>,
    events: EventSink,
}

fn load_or_create_key(dir: &PathBuf) -> Result<SecretKey> {
    let path = dir.join("device.key");
    if let Ok(bytes) = std::fs::read(&path) {
        let arr: [u8; 32] = bytes.as_slice().try_into().map_err(|_| anyhow!("файл ключа повреждён"))?;
        return Ok(SecretKey::from_bytes(&arr));
    }
    let key = SecretKey::generate();
    std::fs::create_dir_all(dir)?;
    std::fs::write(&path, key.to_bytes())?;
    Ok(key)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn short_key(id: &PublicKey) -> String {
    let h = id.to_string().to_uppercase();
    format!("{}·{}", &h[..4], &h[4..8])
}

impl Net {
    pub async fn start(
        events: EventSink,
        dir: PathBuf,
        nick: String,
        audio: Arc<Audio>,
        admin_pub: PublicKey,
    ) -> Result<Arc<Self>> {
        let key = load_or_create_key(&dir)?;
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(key)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .context("не удалось открыть сетевой порт")?;

        let net = Arc::new(Self {
            endpoint,
            admin_key: RwLock::new(auth::load_admin_key(&dir, &admin_pub)),
            roster: RwLock::new(Roster::load(&dir, &admin_pub)),
            invites: Mutex::new(Invites::load(&dir)),
            requests: Mutex::new(HashMap::new()),
            peers: RwLock::new(HashMap::new()),
            dialing: Mutex::new(HashSet::new()),
            contacts: RwLock::new(auth::load_contacts(&dir)),
            join: RwLock::new(String::new()),
            local_nick: RwLock::new(nick),
            redial: Notify::new(),
            dir,
            admin_pub,
            audio,
            events,
        });
        net.refresh_own_admin_cert();

        // Входящие соединения.
        let n = net.clone();
        tokio::spawn(async move {
            while let Some(incoming) = n.endpoint.accept().await {
                let n = n.clone();
                tokio::spawn(async move {
                    let res: Result<()> = async {
                        let conn = incoming.await?;
                        let (send, recv) = conn.accept_bi().await?;
                        n.run_conn(conn, send, recv, false, None).await
                    }
                    .await;
                    if let Err(e) = res {
                        eprintln!("[net] входящее: {e:#}");
                    }
                });
            }
        });

        // Автоподключение ко всем участникам из списка.
        let n = net.clone();
        tokio::spawn(async move {
            loop {
                n.dial_missing();
                tokio::select! {
                    _ = tokio::time::sleep(REDIAL_EVERY) => {}
                    _ = n.redial.notified() => {}
                }
            }
        });

        // Раз в 200 мс: кто говорит и пинг.
        let n = net.clone();
        tokio::spawn(async move {
            let mut last = String::new();
            let mut tick = tokio::time::interval(Duration::from_millis(200));
            loop {
                tick.tick().await;
                let view = n.peers_view();
                let me_speaking = n.audio.is_transmitting();
                let json = serde_json::to_string(&(&view, me_speaking)).unwrap_or_default();
                if json != last {
                    last = json;
                    n.emit("peers", (&view, me_speaking));
                }
            }
        });

        Ok(net)
    }

    fn emit(&self, name: &str, payload: impl Serialize) {
        if let Ok(v) = serde_json::to_value(payload) {
            (self.events)(name, v);
        }
    }

    /// Закрыть все соединения (выход из программы, тесты).
    pub async fn shutdown(&self) {
        self.endpoint.close().await;
    }

    pub fn me(&self) -> PublicKey {
        self.endpoint.id()
    }
    pub fn id(&self) -> String {
        self.me().to_string()
    }
    pub fn peer_count(&self) -> usize {
        self.peers.read().unwrap().len()
    }
    pub fn is_admin(&self) -> bool {
        self.admin_key.read().unwrap().is_some()
    }
    fn my_cert(&self) -> Option<SignedCert> {
        self.roster.read().unwrap().cert_of(&self.me()).cloned()
    }
    pub fn nick(&self) -> String {
        self.my_cert().map(|c| c.cert.nick).unwrap_or_else(|| self.local_nick.read().unwrap().clone())
    }

    pub fn state(&self) -> StateView {
        StateView {
            id: self.id(),
            nick: self.nick(),
            member: self.my_cert().is_some(),
            admin: self.is_admin(),
            join: self.join.read().unwrap().clone(),
        }
    }
    fn emit_state(&self) {
        self.emit("state", self.state());
    }

    // ---------- Админ ----------

    /// Комп админа выписывает пропуск сам себе (и обновляет его при смене ника).
    fn refresh_own_admin_cert(&self) {
        let Some(key) = self.admin_key.read().unwrap().clone() else { return };
        let nick = self.local_nick.read().unwrap().clone();
        if nick.is_empty() {
            return;
        }
        if let Some(c) = self.my_cert() {
            if c.cert.nick == nick && c.cert.admin {
                return;
            }
        }
        let cert = SignedCert::issue(&key, Cert { node: self.me(), nick, issued_at: now_ms(), admin: true });
        self.update_roster(|r| r.add_cert(cert, &self.admin_pub));
    }

    pub fn set_nick(&self, nick: String) -> Result<()> {
        if auth::nick_key(&nick).is_empty() {
            bail!("в нике должна быть хотя бы одна буква или цифра");
        }
        if let Some(other) = self.roster.read().unwrap().nick_taken(&nick, &self.me()) {
            bail!("ник «{other}» уже занят, выбери другой");
        }
        *self.local_nick.write().unwrap() = nick;
        self.refresh_own_admin_cert();
        self.emit_state();
        Ok(())
    }

    pub fn import_admin(&self, code: &str, password: &str) -> Result<()> {
        let (key, from) = auth::import_admin_code(code, password, &self.admin_pub)?;
        auth::save_admin_key(&self.dir, &key)?;
        if from != self.me() {
            let mut c = self.contacts.write().unwrap();
            if !c.contains(&from) {
                c.push(from);
                auth::save_contacts(&self.dir, &c);
            }
        }
        *self.admin_key.write().unwrap() = Some(key);
        self.refresh_own_admin_cert();
        self.emit_state();
        self.redial.notify_one();
        Ok(())
    }

    pub fn export_admin(&self, password: &str) -> Result<String> {
        let key = self.admin_key.read().unwrap().clone().ok_or_else(|| anyhow!("ты не админ"))?;
        auth::export_admin_code(&key, &self.me(), password)
    }

    pub fn create_invite(&self) -> Result<String> {
        if !self.is_admin() {
            bail!("коды приглашения создаёт админ");
        }
        let mut inv = self.invites.lock().unwrap();
        let token = inv.create(now_ms());
        inv.save(&self.dir);
        Ok(auth::encode_invite(&self.me(), &token))
    }

    pub fn requests(&self) -> Vec<RequestView> {
        let mut v: Vec<RequestView> = self
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|(id, r)| RequestView { id: id.to_string(), nick: r.nick.clone(), key: short_key(id), at: r.at })
            .collect();
        v.sort_by_key(|r| r.at);
        v
    }
    fn emit_requests(&self) {
        self.emit("requests", self.requests());
    }

    pub fn respond(&self, id: &str, accept: bool) -> Result<()> {
        let key = self.admin_key.read().unwrap().clone().ok_or_else(|| anyhow!("ты не админ"))?;
        let id: EndpointId = id.parse().map_err(|_| anyhow!("неверный ключ"))?;
        if accept {
            let nick = self.requests.lock().unwrap().get(&id).map(|r| r.nick.clone()).ok_or_else(|| anyhow!("заявка уже закрыта"))?;
            if let Some(other) = self.roster.read().unwrap().nick_taken(&nick, &id) {
                bail!("ник «{other}» уже занят. Отклони заявку, пусть друг выберет другой ник");
            }
        }
        let req = self.requests.lock().unwrap().remove(&id).ok_or_else(|| anyhow!("заявка уже закрыта"))?;
        {
            let mut inv = self.invites.lock().unwrap();
            inv.consume(&req.token);
            inv.save(&self.dir);
        }
        if accept {
            let cert = SignedCert::issue(
                &key,
                Cert { node: id, nick: req.nick.clone(), issued_at: now_ms(), admin: false },
            );
            self.update_roster(|r| r.add_cert(cert.clone(), &self.admin_pub));
            let roster = self.roster.read().unwrap().clone();
            let _ = req.ctrl.send(Ctrl::JoinAccepted { cert, roster });
            self.emit("toast", format!("{} теперь с нами", req.nick));
        } else {
            let _ = req.ctrl.send(Ctrl::JoinDenied { reason: "админ отклонил заявку".into() });
        }
        // Даём сообщению уйти, потом закрываем.
        let conn = req.conn;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            conn.close(0u32.into(), b"done");
        });
        self.emit_requests();
        Ok(())
    }

    pub fn revoke(&self, id: &str) -> Result<()> {
        let key = self.admin_key.read().unwrap().clone().ok_or_else(|| anyhow!("ты не админ"))?;
        let node: EndpointId = id.parse().map_err(|_| anyhow!("неверный ключ"))?;
        if node == self.me() {
            bail!("нельзя забрать доступ у самого себя");
        }
        let rev = SignedRevocation::issue(&key, Revocation { node, at: now_ms() });
        self.update_roster(|r| r.add_revocation(rev, &self.admin_pub));
        Ok(())
    }

    pub fn members(&self) -> Vec<MemberView> {
        let peers = self.peers.read().unwrap();
        let me = self.me();
        let mut v: Vec<MemberView> = self
            .roster
            .read()
            .unwrap()
            .members()
            .into_iter()
            .map(|c| MemberView {
                id: c.node.to_string(),
                nick: c.nick.clone(),
                admin: c.admin,
                online: c.node == me || peers.contains_key(&c.node),
                me: c.node == me,
            })
            .collect();
        v.sort_by(|a, b| a.nick.to_lowercase().cmp(&b.nick.to_lowercase()));
        v
    }

    /// Изменить список участников; если изменился: сохранить, разослать всем, выкинуть отозванных.
    fn update_roster(&self, f: impl FnOnce(&mut Roster) -> bool) {
        let changed = {
            let mut r = self.roster.write().unwrap();
            let changed = f(&mut r);
            if changed {
                r.save(&self.dir);
            }
            changed
        };
        if !changed {
            return;
        }
        let roster = self.roster.read().unwrap().clone();
        {
            let mut peers = self.peers.write().unwrap();
            for (id, p) in peers.iter_mut() {
                if let Some(c) = roster.cert_of(id) {
                    p.nick = c.cert.nick.clone();
                }
                let _ = p.ctrl.send(Ctrl::Roster { roster: roster.clone() });
                if roster.is_revoked(id) {
                    // Сначала даём узнать об отзыве, потом рвём соединение.
                    let conn = p.conn.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        conn.close(1u32.into(), b"revoked");
                    });
                }
            }
        }
        if roster.is_revoked(&self.me()) {
            self.emit("toast", "Админ забрал у тебя доступ".to_string());
        }
        self.emit("members", self.members());
        self.emit_state();
        self.redial.notify_one();
    }

    // ---------- Вход по коду ----------

    pub async fn join(self: &Arc<Self>, nick: String, code: &str) -> Result<()> {
        let (admin_device, token) = auth::decode_invite(code)?;
        if admin_device == self.me() {
            bail!("это твой собственный код");
        }
        *self.local_nick.write().unwrap() = nick.clone();
        *self.join.write().unwrap() = "sending".into();
        self.emit_state();
        let res = async {
            let conn = tokio::time::timeout(
                Duration::from_secs(25),
                self.endpoint.connect(EndpointAddr::new(admin_device), ALPN),
            )
            .await
            .map_err(|_| anyhow!("комп админа не отвечает. Попроси его открыть Туман и попробуй ещё раз"))?
            .map_err(|e| anyhow!("не удалось подключиться к админу: {e}"))?;
            let (send, recv) = conn.open_bi().await?;
            let n = self.clone();
            tokio::spawn(async move {
                if let Err(e) = n.run_conn(conn, send, recv, true, Some((nick, token))).await {
                    eprintln!("[net] заявка: {e:#}");
                }
            });
            Ok(())
        }
        .await;
        if res.is_err() {
            *self.join.write().unwrap() = String::new();
            self.emit_state();
        }
        res
    }

    // ---------- Соединения ----------

    fn dial_missing(self: &Arc<Self>) {
        if self.my_cert().is_none() {
            return;
        }
        let me = self.me();
        let targets: Vec<PublicKey> = {
            let peers = self.peers.read().unwrap();
            let mut dialing = self.dialing.lock().unwrap();
            let roster = self.roster.read().unwrap();
            let contacts = self.contacts.read().unwrap();
            roster
                .members()
                .into_iter()
                .map(|c| c.node)
                .chain(contacts.iter().copied().filter(|c| !roster.is_revoked(c)))
                .collect::<HashSet<_>>()
                .into_iter()
                .filter(|id| *id != me && !peers.contains_key(id) && dialing.insert(*id))
                .collect()
        };
        for id in targets {
            let n = self.clone();
            tokio::spawn(async move {
                // Чтобы два компа не звонили друг другу одновременно, первым звонит тот,
                // у кого ключ меньше. Второй ждёт и звонит, только если звонка так и не было.
                if me > id {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    if n.peers.read().unwrap().contains_key(&id) {
                        n.dialing.lock().unwrap().remove(&id);
                        return;
                    }
                }
                let res: Result<()> = async {
                    let conn = tokio::time::timeout(
                        Duration::from_secs(15),
                        n.endpoint.connect(EndpointAddr::new(id), ALPN),
                    )
                    .await??;
                    let (send, recv) = conn.open_bi().await?;
                    n.dialing.lock().unwrap().remove(&id);
                    n.clone().run_conn(conn, send, recv, true, None).await
                }
                .await;
                n.dialing.lock().unwrap().remove(&id);
                if let Err(e) = res {
                    // Друг просто не в сети: это нормально, попробуем позже.
                    let _ = e;
                }
            });
        }
    }

    pub fn send_chat(&self, text: String) -> ChatView {
        let ts = now_ms();
        for p in self.peers.read().unwrap().values() {
            let _ = p.ctrl.send(Ctrl::Chat { text: text.clone(), ts });
        }
        ChatView { from: self.id(), nick: self.nick(), text, ts, mine: true }
    }

    /// Голосовой пакет всем участникам. Вызывается из звукового потока, не блокирует.
    pub fn broadcast_voice(&self, packet: Bytes) {
        for p in self.peers.read().unwrap().values() {
            let _ = p.conn.send_datagram(packet.clone());
        }
    }

    fn peers_view(&self) -> Vec<PeerView> {
        let peers = self.peers.read().unwrap();
        let mut v: Vec<PeerView> = peers
            .iter()
            .map(|(id, p)| {
                let paths = p.conn.paths();
                let sel = paths.iter().find(|x| x.is_selected());
                PeerView {
                    id: id.to_string(),
                    nick: p.nick.clone(),
                    speaking: self.audio.is_speaking(id.as_bytes()),
                    ping_ms: sel.as_ref().map(|x| x.rtt().as_millis() as u32),
                    relay: sel.map(|x| x.is_relay()).unwrap_or(true),
                }
            })
            .collect();
        v.sort_by(|a, b| a.nick.cmp(&b.nick));
        v
    }

    async fn run_conn(
        self: Arc<Self>,
        conn: Connection,
        mut send: SendStream,
        mut recv: RecvStream,
        outgoing: bool,
        join: Option<(String, [u8; 6])>,
    ) -> Result<()> {
        let id = conn.remote_id();
        let (tx, mut rx) = mpsc::unbounded_channel::<Ctrl>();

        // Писатель запускается сразу: поток QUIC появляется у собеседника только после
        // первых байт, иначе обе стороны ждут друг друга.
        let writer = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write_frame(&mut send, &msg).await.is_err() {
                    break;
                }
            }
            let _ = send.finish();
        });

        let first = if let Some((nick, token)) = &join {
            Some(Ctrl::Join { nick: nick.clone(), token: *token })
        } else {
            self.my_cert().map(|cert| Ctrl::Hello { cert })
        };
        let Some(first) = first else {
            // Нас самих ещё не пустили: ни с кем не разговариваем.
            conn.close(2u32.into(), b"not a member");
            writer.abort();
            return Ok(());
        };
        tx.send(first)?;

        let res = if join.is_some() {
            self.join_session(&conn, &mut recv).await
        } else {
            match tokio::time::timeout(Duration::from_secs(10), read_frame(&mut recv)).await?? {
                Ctrl::Hello { cert } => self.member_session(&conn, &mut recv, tx, cert, outgoing).await,
                Ctrl::Join { nick, token } => self.request_session(&conn, &mut recv, tx, nick, token).await,
                _ => Err(anyhow!("непонятное начало разговора")),
            }
        };
        if res.is_err() {
            conn.close(3u32.into(), b"denied");
        }
        writer.abort();
        let _ = id;
        res
    }

    /// Мы подали заявку и ждём ответа админа.
    async fn join_session(&self, conn: &Connection, recv: &mut RecvStream) -> Result<()> {
        loop {
            let msg = match read_frame(recv).await {
                Ok(m) => m,
                Err(_) => {
                    let mut j = self.join.write().unwrap();
                    if j.as_str() == "pending" || j.as_str() == "sending" {
                        *j = "denied: связь с админом прервалась, отправь заявку ещё раз".into();
                    }
                    drop(j);
                    self.emit_state();
                    return Ok(());
                }
            };
            match msg {
                Ctrl::Hello { .. } => {}
                Ctrl::JoinPending => {
                    *self.join.write().unwrap() = "pending".into();
                    self.emit_state();
                }
                Ctrl::JoinAccepted { cert, roster } => {
                    if cert.cert.node != self.me() || !cert.verify(&self.admin_pub) {
                        bail!("админ прислал чужой пропуск");
                    }
                    *self.join.write().unwrap() = String::new();
                    self.update_roster(|r| {
                        let a = r.merge(roster, &self.admin_pub);
                        r.add_cert(cert, &self.admin_pub) | a
                    });
                    self.emit("toast", "Тебя пустили. Добро пожаловать!".to_string());
                    conn.close(0u32.into(), b"thanks");
                    return Ok(());
                }
                Ctrl::JoinDenied { reason } => {
                    *self.join.write().unwrap() = format!("denied: {reason}");
                    self.emit_state();
                    conn.close(0u32.into(), b"ok");
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    /// К нам, админу, пришли с кодом приглашения.
    async fn request_session(
        &self,
        conn: &Connection,
        recv: &mut RecvStream,
        tx: mpsc::UnboundedSender<Ctrl>,
        nick: String,
        token: [u8; 6],
    ) -> Result<()> {
        let id = conn.remote_id();
        let nick: String = nick.trim().chars().take(24).collect();
        if !self.is_admin() {
            let _ = tx.send(Ctrl::JoinDenied { reason: "этот комп не принимает заявки".into() });
            tokio::time::sleep(Duration::from_millis(500)).await;
            bail!("заявка не админу");
        }
        if self.roster.read().unwrap().is_revoked(&id) {
            let _ = tx.send(Ctrl::JoinDenied { reason: "доступ для этого компа закрыт".into() });
            tokio::time::sleep(Duration::from_millis(500)).await;
            bail!("заявка от отозванного");
        }
        if nick.is_empty() || !self.invites.lock().unwrap().is_valid(&token, now_ms()) {
            let _ = tx.send(Ctrl::JoinDenied { reason: "код неверный или устарел, попроси новый".into() });
            tokio::time::sleep(Duration::from_millis(500)).await;
            bail!("неверный код");
        }
        if auth::nick_key(&nick).is_empty() {
            let _ = tx.send(Ctrl::JoinDenied { reason: "в нике должна быть хотя бы одна буква или цифра".into() });
            tokio::time::sleep(Duration::from_millis(500)).await;
            bail!("пустой ник");
        }
        let taken = self.roster.read().unwrap().nick_taken(&nick, &id);
        let pending_same = self
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(rid, r)| *rid != id && auth::nick_key(&r.nick) == auth::nick_key(&nick));
        if let Some(other) = taken.or(pending_same.then(|| nick.clone())) {
            // Код не сгорает: друг просто выберет другой ник и отправит заявку снова.
            let _ = tx.send(Ctrl::JoinDenied { reason: format!("ник «{other}» уже занят, выбери другой") });
            tokio::time::sleep(Duration::from_millis(500)).await;
            bail!("ник занят");
        }
        tx.send(Ctrl::JoinPending)?;
        self.requests.lock().unwrap().insert(
            id,
            Request { nick: nick.clone(), token, at: now_ms(), ctrl: tx, conn: conn.clone() },
        );
        self.emit_requests();
        self.emit("toast", format!("{nick} просится войти"));

        // Держим соединение, пока админ не ответит или заявитель не уйдёт.
        while read_frame(recv).await.is_ok() {}
        let mut reqs = self.requests.lock().unwrap();
        if reqs.get(&id).is_some_and(|r| r.conn.stable_id() == conn.stable_id()) {
            reqs.remove(&id);
            drop(reqs);
            self.emit_requests();
        }
        Ok(())
    }

    /// Обычный разговор двух участников.
    async fn member_session(
        self: &Arc<Self>,
        conn: &Connection,
        recv: &mut RecvStream,
        tx: mpsc::UnboundedSender<Ctrl>,
        cert: SignedCert,
        outgoing: bool,
    ) -> Result<()> {
        let id = conn.remote_id();
        if cert.cert.node != id {
            bail!("пропуск выписан на другой комп");
        }
        if !cert.verify(&self.admin_pub) {
            bail!("пропуск подписан не админом");
        }
        if self.roster.read().unwrap().is_revoked(&id) {
            bail!("доступ отозван");
        }
        // Пропуск настоящий: запомним (вдруг это новый участник, о котором мы ещё не знали).
        self.update_roster(|r| r.add_cert(cert.clone(), &self.admin_pub));
        let nick = cert.cert.nick.clone();

        // Если два компа позвонили друг другу одновременно, остаётся соединение,
        // начатое компом с меньшим ключом. Обе стороны решают одинаково.
        let me = self.me();
        let initiator = |out: bool| if out { me } else { id };
        {
            let mut peers = self.peers.write().unwrap();
            if let Some(old) = peers.get(&id) {
                let old_init = if old.conn.side().is_client() { me } else { id };
                if initiator(outgoing) > old_init {
                    drop(peers);
                    conn.close(0u32.into(), b"duplicate");
                    return Ok(());
                }
                old.conn.close(0u32.into(), b"duplicate");
            }
            peers.insert(id, Peer { nick: nick.clone(), conn: conn.clone(), ctrl: tx.clone() });
        }
        self.audio.add_peer(*id.as_bytes());
        let roster = self.roster.read().unwrap().clone();
        let _ = tx.send(Ctrl::Roster { roster });
        self.emit("members", self.members());

        // Приём голоса.
        let audio = self.audio.clone();
        let c2 = conn.clone();
        let voice = tokio::spawn(async move {
            while let Ok(d) = c2.read_datagram().await {
                if d.len() > 4 {
                    let seq = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
                    audio.push_packet(id.as_bytes(), seq, d.slice(4..));
                }
            }
        });

        loop {
            match read_frame(recv).await {
                Ok(Ctrl::Roster { roster }) => {
                    self.update_roster(|r| r.merge(roster, &self.admin_pub));
                }
                Ok(Ctrl::Chat { text, ts }) => {
                    let text: String = text.chars().take(4000).collect();
                    let nick = self.peers.read().unwrap().get(&id).map(|p| p.nick.clone()).unwrap_or_default();
                    self.emit("chat", ChatView { from: id.to_string(), nick, text, ts, mine: false });
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }

        voice.abort();
        let still_ours = {
            let mut peers = self.peers.write().unwrap();
            match peers.get(&id) {
                Some(p) if p.conn.stable_id() == conn.stable_id() => {
                    peers.remove(&id);
                    true
                }
                _ => false,
            }
        };
        if still_ours {
            self.audio.remove_peer(id.as_bytes());
            self.emit("members", self.members());
            self.redial.notify_one();
        }
        Ok(())
    }
}

async fn write_frame(send: &mut SendStream, msg: &Ctrl) -> Result<()> {
    let body = serde_json::to_vec(msg)?;
    send.write_all(&(body.len() as u32).to_be_bytes()).await?;
    send.write_all(&body).await?;
    Ok(())
}

async fn read_frame(recv: &mut RecvStream) -> Result<Ctrl> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("слишком большое сообщение");
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
