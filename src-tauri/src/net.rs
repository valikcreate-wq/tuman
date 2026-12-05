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
    audio::{Audio, Cue},
    auth::{self, Cert, Config, FileRef, Invites, Prank, Revocation, Roster, SignedCert, SignedConfig, SignedPrank, SignedRevocation},
    chat::{self, Attachment, Group, Msg, SignedGroup, SignedMsg, Store, GENERAL},
    blobs::{self, Blobs},
    faceit::FaceitStats,
    game::Playing,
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
    Chat { m: SignedMsg },
    /// «Вот последнее, что я видел от каждого автора»
    Sync { have: HashMap<String, u64> },
    SyncData { msgs: Vec<SignedMsg>, groups: Vec<SignedGroup> },
    Group { g: SignedGroup },
    /// В голосе какой группы я сейчас (None = не в голосе)
    /// Призыв «Зайди, заебал» (SPEC 3.6)
    Summon {
        id: String,
        group: String,
        game: Option<String>,
    },
    SummonReply {
        id: String,
        yes: bool,
    },
    /// Прикол от админа (включить или снять)
    Prank {
        p: SignedPrank,
    },
    /// Друг попался: скример сработал
    PrankFired,
    /// «Сообщить о баге»: комментарий и журнал, идёт только админу
    BugReport {
        text: String,
        log: String,
    },
    Presence {
        voice: Option<String>,
        #[serde(default)]
        game: Option<Playing>,
        #[serde(default)]
        faceit: Option<FaceitStats>,
    },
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
    pub voice: Option<String>,
    pub game: Option<Playing>,
    pub faceit: Option<FaceitStats>,
    /// Примерная задержка голоса «изо рта в ухо», мс: обработка + половина пинга
    pub voice_ms: Option<u32>,
}

#[derive(Serialize, Clone)]
pub struct ChatView {
    pub id: String,
    pub group: String,
    pub from: String,
    pub nick: String,
    pub text: String,
    pub ts: u64,
    pub mine: bool,
    pub attachments: Vec<Attachment>,
}

#[derive(Serialize, Clone)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    pub members: Vec<String>,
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
    voice: Option<String>,
    game: Option<Playing>,
    faceit: Option<FaceitStats>,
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
    store: Store,
    my_voice: RwLock<Option<String>>,
    playing: RwLock<Option<Playing>>,
    faceit: RwLock<Option<FaceitStats>>,
    blobs: Blobs,
    /// У админа: приколы для друзей (кому, что, сработал ли)
    pranks: Mutex<HashMap<PublicKey, SignedPrank>>,
    prank_fired: Mutex<HashSet<PublicKey>>,
    /// У друга: прикол, который на нём сейчас
    my_prank: RwLock<Option<SignedPrank>>,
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

        let store = Store::open(&dir).context("не удалось открыть базу чата")?;
        let net = Arc::new(Self {
            store,
            my_voice: RwLock::new(None),
            playing: RwLock::new(None),
            faceit: RwLock::new(None),
            blobs: Blobs::new(&dir),
            pranks: Mutex::new(load_json(&dir.join("pranks.json")).unwrap_or_default()),
            prank_fired: Mutex::new(HashSet::new()),
            my_prank: RwLock::new(load_json(&dir.join("my_prank.json"))),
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
        net.audio.set_in_voice(false);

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
                        crate::tlog!("[net] входящее: {e:#}");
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
                let me_speaking = n.audio.is_transmitting() && n.my_voice.read().unwrap().is_some();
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
                    crate::tlog!("[net] заявка: {e:#}");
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

    // ---------- Чат и группы ----------

    fn nick_of(&self, id: &PublicKey) -> String {
        let r = self.roster.read().unwrap();
        r.certs.iter().find(|c| &c.cert.node == id).map(|c| c.cert.nick.clone()).unwrap_or_else(|| "?".into())
    }

    fn view(&self, m: &SignedMsg) -> ChatView {
        ChatView {
            id: m.msg.id.clone(),
            group: m.msg.group.clone(),
            from: m.msg.author.to_string(),
            nick: self.nick_of(&m.msg.author),
            text: m.msg.text.clone(),
            ts: m.msg.ts,
            mine: m.msg.author == self.me(),
            attachments: m.msg.attachments.clone(),
        }
    }

    /// Кто в группе. «Общий» = все принятые.
    fn group_members(&self, gid: &str) -> Option<Vec<PublicKey>> {
        let roster = self.roster.read().unwrap();
        if gid == GENERAL {
            return Some(roster.members().into_iter().map(|c| c.node).collect());
        }
        let g = self.store.group(gid)?;
        Some(g.group.members.into_iter().filter(|m| roster.cert_of(m).is_some()).collect())
    }
    fn in_group(&self, gid: &str, who: &PublicKey) -> bool {
        self.group_members(gid).is_some_and(|m| m.contains(who))
    }

    pub fn groups(&self) -> Vec<GroupView> {
        let me = self.me();
        let mut v = vec![GroupView {
            id: GENERAL.into(),
            name: "Общий".into(),
            members: self.group_members(GENERAL).unwrap_or_default().iter().map(|m| m.to_string()).collect(),
        }];
        let mut others: Vec<GroupView> = self
            .store
            .groups()
            .into_iter()
            .filter(|g| g.group.members.contains(&me))
            .map(|g| GroupView {
                members: self.group_members(&g.group.id).unwrap_or_default().iter().map(|m| m.to_string()).collect(),
                id: g.group.id,
                name: g.group.name,
            })
            .collect();
        others.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        v.extend(others);
        v
    }

    fn parse_members(&self, ids: &[String]) -> Result<Vec<PublicKey>> {
        let roster = self.roster.read().unwrap();
        let mut out = vec![];
        for id in ids {
            let k: PublicKey = id.parse().map_err(|_| anyhow!("неверный ключ участника"))?;
            if roster.cert_of(&k).is_none() {
                bail!("позвать можно только тех, кого принял админ");
            }
            if !out.contains(&k) {
                out.push(k);
            }
        }
        Ok(out)
    }

    pub fn create_group(&self, name: &str, members: &[String]) -> Result<GroupView> {
        let name: String = name.trim().chars().take(32).collect();
        if name.is_empty() {
            bail!("у группы должно быть название");
        }
        if self.my_cert().is_none() {
            bail!("тебя ещё не приняли");
        }
        let me = self.me();
        let mut list = self.parse_members(members)?;
        if !list.contains(&me) {
            list.insert(0, me);
        }
        let g = Group { id: chat::random_id(), name, created_by: me, members: list, rev: 1, editor: me };
        self.publish_group(SignedGroup::new(self.endpoint.secret_key(), g.clone()));
        Ok(self.groups().into_iter().find(|v| v.id == g.id).expect("группа только что создана"))
    }

    pub fn add_members(&self, gid: &str, members: &[String]) -> Result<()> {
        let mut g = self.store.group(gid).ok_or_else(|| anyhow!("нет такой группы"))?.group;
        if !g.members.contains(&self.me()) {
            bail!("ты не в этой группе");
        }
        for m in self.parse_members(members)? {
            if !g.members.contains(&m) {
                g.members.push(m);
            }
        }
        g.rev += 1;
        g.editor = self.me();
        self.publish_group(SignedGroup::new(self.endpoint.secret_key(), g));
        Ok(())
    }

    fn publish_group(&self, g: SignedGroup) {
        if self.store.accept_group(&g) {
            self.share_group(&g, None);
            self.emit("groups", self.groups());
        }
    }

    fn share_group(&self, g: &SignedGroup, except: Option<&PublicKey>) {
        for (id, p) in self.peers.read().unwrap().iter() {
            if Some(id) != except && g.group.members.contains(id) {
                let _ = p.ctrl.send(Ctrl::Group { g: g.clone() });
            }
        }
    }

    pub fn messages(&self, gid: &str) -> Vec<ChatView> {
        if !self.in_group(gid, &self.me()) {
            return vec![];
        }
        self.store.recent(gid, 300).iter().map(|m| self.view(m)).collect()
    }

    pub fn send_chat(&self, gid: &str, text: String, attachments: Vec<Attachment>) -> Result<ChatView> {
        let text: String = text.trim().chars().take(chat::MAX_TEXT).collect();
        if text.is_empty() && attachments.is_empty() {
            bail!("пустое сообщение");
        }
        if !self.in_group(gid, &self.me()) {
            bail!("ты не в этой группе");
        }
        let m = SignedMsg::new(
            self.endpoint.secret_key(),
            Msg { id: chat::random_id(), group: gid.into(), author: self.me(), ts: now_ms(), text, attachments },
        );
        self.store.insert(&m);
        // Если сейчас никого нет в сети, сообщение лежит в базе и уйдёт при первой встрече.
        self.relay_msg(&m, None);
        Ok(self.view(&m))
    }

    fn relay_msg(&self, m: &SignedMsg, except: Option<&PublicKey>) {
        let members = self.group_members(&m.msg.group).unwrap_or_default();
        for (id, p) in self.peers.read().unwrap().iter() {
            if Some(id) != except && *id != m.msg.author && members.contains(id) {
                let _ = p.ctrl.send(Ctrl::Chat { m: m.clone() });
            }
        }
    }

    /// Пришло сообщение (напрямую или пересланное). Проверить, сохранить, показать, переслать.
    fn accept_msg(&self, m: SignedMsg, from: &PublicKey) {
        if !m.verify() || !self.in_group(&m.msg.group, &m.msg.author) || !self.in_group(&m.msg.group, &self.me()) {
            return;
        }
        let atts_ok = m.msg.attachments.iter().all(|a| {
            a.url.as_deref().is_none_or(allowed_gif_url) && a.size <= blobs::MAX_FILE && (a.url.is_some() || a.hash.len() == 64)
        });
        if !atts_ok {
            return;
        }
        if self.store.insert(&m) {
            self.emit("chat", self.view(&m));
            self.relay_msg(&m, Some(from));
        }
    }

    // ---------- Призыв ----------

    /// Позвать всех из группы, кто в сети. Вернёт, скольких позвали.
    pub fn summon(&self, gid: &str) -> Result<usize> {
        if !self.in_group(gid, &self.me()) {
            bail!("ты не в этой группе");
        }
        let members = self.group_members(gid).unwrap_or_default();
        let game = self.playing().map(|p| p.name);
        let id = chat::random_id();
        let mut n = 0;
        for (pid, p) in self.peers.read().unwrap().iter() {
            if members.contains(pid) {
                let _ = p.ctrl.send(Ctrl::Summon { id: id.clone(), group: gid.into(), game: game.clone() });
                n += 1;
            }
        }
        Ok(n)
    }

    pub fn summon_reply(&self, to: &str, id: &str, yes: bool) -> Result<()> {
        let to: PublicKey = to.parse().map_err(|_| anyhow!("неверный ключ"))?;
        let peers = self.peers.read().unwrap();
        let p = peers.get(&to).ok_or_else(|| anyhow!("он уже не в сети"))?;
        let _ = p.ctrl.send(Ctrl::SummonReply { id: id.chars().take(64).collect(), yes });
        Ok(())
    }

    // ---------- Прикол ----------

    /// Админ кладёт файл прикола (картинку, гифку, видео, звук) и получает его описание.
    pub fn put_prank_file(&self, bytes: &[u8], mime: &str) -> Result<FileRef> {
        if !self.is_admin() {
            bail!("приколы делает админ");
        }
        let hash = self.blobs.put(bytes)?;
        Ok(FileRef { hash, mime: mime.chars().take(80).collect(), size: bytes.len() as u64 })
    }

    fn save_pranks(&self) {
        let p = self.pranks.lock().unwrap().clone();
        save_json(&self.dir.join("pranks.json"), &p);
    }

    /// Включить прикол другу (или тому, кто ещё в заявках).
    pub fn set_prank(&self, target: &str, wallpaper: Option<FileRef>, screamer: Option<FileRef>, sound: Option<FileRef>, auto_remove: bool) -> Result<()> {
        let admin = self.admin_key.read().unwrap().clone().ok_or_else(|| anyhow!("приколы делает админ"))?;
        let target: PublicKey = target.parse().map_err(|_| anyhow!("неверный ключ"))?;
        if screamer.is_none() && wallpaper.is_none() {
            bail!("выбери хотя бы обои или скример");
        }
        for f in [&wallpaper, &screamer, &sound].into_iter().flatten() {
            if !self.blobs.has(&f.hash) {
                bail!("файл прикола потерялся, выбери его ещё раз");
            }
        }
        let p = SignedPrank::issue(&admin, Prank { target, active: true, wallpaper, screamer, sound, auto_remove, ts: now_ms() });
        self.pranks.lock().unwrap().insert(target, p.clone());
        self.prank_fired.lock().unwrap().remove(&target);
        self.save_pranks();
        self.send_prank_to(&target, p);
        crate::tlog!("[прикол] включён для {}", self.nick_of(&target));
        self.emit("pranks", self.pranks_view());
        Ok(())
    }

    /// Убрать прикол: у друга удалится всё.
    pub fn clear_prank(&self, target: &str) -> Result<()> {
        let admin = self.admin_key.read().unwrap().clone().ok_or_else(|| anyhow!("приколы делает админ"))?;
        let target: PublicKey = target.parse().map_err(|_| anyhow!("неверный ключ"))?;
        self.clear_prank_key(&admin, target);
        Ok(())
    }

    fn clear_prank_key(&self, admin: &SecretKey, target: PublicKey) {
        let p = SignedPrank::issue(
            admin,
            Prank { target, active: false, wallpaper: None, screamer: None, sound: None, auto_remove: false, ts: now_ms() },
        );
        self.pranks.lock().unwrap().insert(target, p.clone());
        self.save_pranks();
        self.send_prank_to(&target, p);
        crate::tlog!("[прикол] снят с {}", self.nick_of(&target));
        self.emit("pranks", self.pranks_view());
    }

    fn send_prank_to(&self, target: &PublicKey, p: SignedPrank) {
        if let Some(peer) = self.peers.read().unwrap().get(target) {
            let _ = peer.ctrl.send(Ctrl::Prank { p });
        }
    }

    /// Для админки: у кого какой прикол и сработал ли.
    pub fn pranks_view(&self) -> Vec<serde_json::Value> {
        let fired = self.prank_fired.lock().unwrap();
        self.pranks
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.prank.active)
            .map(|(id, p)| serde_json::json!({ "id": id.to_string(), "fired": fired.contains(id), "auto_remove": p.prank.auto_remove }))
            .collect()
    }

    /// У друга: что сейчас на нём (для окна).
    pub fn my_prank(&self) -> Option<Prank> {
        self.my_prank.read().unwrap().as_ref().filter(|p| p.prank.active).map(|p| p.prank.clone())
    }

    /// У друга: файл прикола (только из его прикола).
    pub fn prank_file(&self, hash: &str) -> Option<Vec<u8>> {
        let ok = self.my_prank.read().unwrap().as_ref().is_some_and(|p| p.prank.active && p.hashes().iter().any(|h| h == hash));
        if ok { self.blobs.get(hash) } else { None }
    }

    /// Друг нажал ловушку: сообщить админу, при «убрать само» снять у себя.
    pub fn prank_fired(&self) {
        let roster = self.roster.read().unwrap();
        for (id, p) in self.peers.read().unwrap().iter() {
            if roster.cert_of(id).is_some_and(|c| c.cert.admin) {
                let _ = p.ctrl.send(Ctrl::PrankFired);
            }
        }
        drop(roster);
        let auto = self.my_prank.read().unwrap().as_ref().is_some_and(|p| p.prank.auto_remove);
        if auto {
            self.drop_my_prank();
        }
    }

    fn drop_my_prank(&self) {
        let old = self.my_prank.write().unwrap().take();
        if let Some(old) = old {
            for h in old.hashes() {
                self.blobs.remove(&h);
            }
        }
        let _ = std::fs::remove_file(self.dir.join("my_prank.json"));
        self.emit("prank", serde_json::Value::Null);
    }

    /// Пришёл прикол от админа: проверить подпись, скачать файлы, включить или снять.
    async fn receive_prank(&self, p: SignedPrank, conn: &Connection) {
        if p.prank.target != self.me() || !p.verify(&self.admin_pub) {
            return;
        }
        if self.my_prank.read().unwrap().as_ref().is_some_and(|old| old.prank.ts >= p.prank.ts) {
            return;
        }
        if !p.prank.active {
            self.drop_my_prank();
            // Запомним снятие, чтобы старый прикол не вернулся.
            *self.my_prank.write().unwrap() = Some(p.clone());
            save_json(&self.dir.join("my_prank.json"), &p);
            return;
        }
        for h in p.hashes() {
            if self.blobs.has(&h) {
                continue;
            }
            match request_blob(conn, &h, "prank").await {
                Ok(bytes) => {
                    if self.blobs.put_verified(&h, &bytes).is_err() {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
        save_json(&self.dir.join("my_prank.json"), &p);
        *self.my_prank.write().unwrap() = Some(p.clone());
        self.emit("prank", &p.prank);
    }

    // ---------- Сообщить о баге ----------

    /// Отправить журнал админам, кто сейчас в сети. Вернёт, скольким ушло.
    pub fn report_bug(&self, text: &str, log: String) -> Result<usize> {
        let roster = self.roster.read().unwrap();
        let mut n = 0;
        for (id, p) in self.peers.read().unwrap().iter() {
            if roster.cert_of(id).is_some_and(|c| c.cert.admin) {
                let _ = p.ctrl.send(Ctrl::BugReport { text: text.chars().take(2000).collect(), log: log.clone() });
                n += 1;
            }
        }
        if n == 0 {
            bail!("админ сейчас не в сети, отправь, когда он зайдёт");
        }
        Ok(n)
    }

    // ---------- Файлы ----------

    /// Сохранить свой файл и отправить сообщение с ним.
    pub fn send_file(&self, gid: &str, text: String, name: &str, mime: &str, bytes: &[u8]) -> Result<ChatView> {
        let hash = self.blobs.put(bytes)?;
        let kind = if mime == "image/gif" {
            "gif"
        } else if mime.starts_with("image/") {
            "image"
        } else {
            "file"
        };
        let att = Attachment {
            kind: kind.into(),
            name: name.chars().take(120).collect(),
            mime: mime.chars().take(80).collect(),
            size: bytes.len() as u64,
            hash,
            url: None,
        };
        self.send_chat(gid, text, vec![att])
    }

    /// Гифка из поиска: отправляется только ссылка, картинку каждый грузит сам при открытом чате.
    pub fn send_gif(&self, gid: &str, url: &str, name: &str) -> Result<ChatView> {
        if !allowed_gif_url(url) {
            bail!("гифки можно отправлять только из поиска Tenor");
        }
        let att = Attachment {
            kind: "gif".into(),
            name: name.chars().take(120).collect(),
            mime: "image/gif".into(),
            size: 0,
            hash: String::new(),
            url: Some(url.into()),
        };
        self.send_chat(gid, String::new(), vec![att])
    }

    /// Достать файл: с диска, а если его нет, у автора или у любого участника группы.
    pub async fn fetch_blob(&self, hash: &str, gid: &str, author: Option<PublicKey>) -> Result<Vec<u8>> {
        if let Some(b) = self.blobs.get(hash) {
            return Ok(b);
        }
        if !self.store.references(gid, hash) {
            bail!("такого файла нет в этом чате");
        }
        let mut order: Vec<Connection> = vec![];
        {
            let peers = self.peers.read().unwrap();
            if let Some(a) = author.and_then(|a| peers.get(&a)) {
                order.push(a.conn.clone());
            }
            let members = self.group_members(gid).unwrap_or_default();
            for (id, p) in peers.iter() {
                if Some(*id) != author && members.contains(id) {
                    order.push(p.conn.clone());
                }
            }
        }
        for conn in order {
            match tokio::time::timeout(Duration::from_secs(120), request_blob(&conn, hash, gid)).await {
                Ok(Ok(bytes)) => {
                    self.blobs.put_verified(hash, &bytes)?;
                    return Ok(bytes);
                }
                _ => continue,
            }
        }
        bail!("файл сейчас не у кого взять: автор и остальные не в сети")
    }

    /// Кто-то просит файл. Отдаём, только если он в группе, где этот файл отправили.
    async fn serve_blob(&self, from: PublicKey, mut send: SendStream, mut recv: RecvStream) -> Result<()> {
        let req = recv.read_to_end(256).await?;
        let (hash, gid): (String, String) = serde_json::from_slice(&req)?;
        let ok = if gid == "prank" {
            // Файл прикола отдаём только тому, на кого прикол.
            self.pranks.lock().unwrap().get(&from).is_some_and(|p| p.prank.active && p.hashes().contains(&hash))
        } else {
            self.in_group(&gid, &from) && self.store.references(&gid, &hash)
        };
        match self.blobs.get(&hash).filter(|_| ok) {
            Some(bytes) => {
                send.write_all(&(bytes.len() as u64).to_be_bytes()).await?;
                send.write_all(&bytes).await?;
            }
            None => send.write_all(&0u64.to_be_bytes()).await?,
        }
        send.finish()?;
        let _ = send.stopped().await;
        Ok(())
    }

    // ---------- Голос по группам ----------

    pub fn voice_group(&self) -> Option<String> {
        self.my_voice.read().unwrap().clone()
    }

    pub fn set_voice(&self, gid: Option<String>) -> Result<()> {
        if let Some(g) = &gid {
            if !self.in_group(g, &self.me()) {
                bail!("ты не в этой группе");
            }
        }
        let was = self.my_voice.read().unwrap().clone();
        *self.my_voice.write().unwrap() = gid.clone();
        self.audio.set_in_voice(gid.is_some());
        if was != gid {
            self.audio.cue(if gid.is_some() { Cue::Join } else { Cue::Leave });
            crate::tlog!("[голос] мой канал: {:?}", gid);
        }
        self.send_presence();
        Ok(())
    }

    fn presence(&self) -> Ctrl {
        Ctrl::Presence {
            voice: self.voice_group(),
            game: self.playing.read().unwrap().clone(),
            faceit: self.faceit.read().unwrap().clone(),
        }
    }
    fn send_presence(&self) {
        let p = self.presence();
        for peer in self.peers.read().unwrap().values() {
            let _ = peer.ctrl.send(p.clone());
        }
    }

    /// Автостатус: во что я сейчас играю (или ничего). Рассылается всем.
    pub fn set_playing(&self, game: Option<Playing>) {
        *self.playing.write().unwrap() = game;
        self.send_presence();
    }
    pub fn playing(&self) -> Option<Playing> {
        self.playing.read().unwrap().clone()
    }

    /// Моя статистика FACEIT для друзей.
    pub fn set_faceit(&self, stats: Option<FaceitStats>) {
        *self.faceit.write().unwrap() = stats;
        self.send_presence();
    }

    /// Ключ FACEIT от админа (общий для всех).
    pub fn faceit_key(&self) -> Option<String> {
        self.roster.read().unwrap().config.as_ref().map(|c| c.config.faceit_key.clone()).filter(|k| !k.is_empty())
    }

    pub fn set_faceit_key(&self, key: &str) -> Result<()> {
        self.edit_config(|c| c.faceit_key = clean_key(key))
    }

    /// Ключ Tenor для гифок от админа (общий для всех).
    pub fn gif_key(&self) -> Option<String> {
        self.roster.read().unwrap().config.as_ref().map(|c| c.config.gif_key.clone()).filter(|k| !k.is_empty())
    }

    pub fn set_gif_key(&self, key: &str) -> Result<()> {
        self.edit_config(|c| c.gif_key = clean_key(key))
    }

    /// Поменять общую настройку от админа, сохранив остальные поля.
    fn edit_config(&self, f: impl FnOnce(&mut Config)) -> Result<()> {
        let admin = self.admin_key.read().unwrap().clone().ok_or_else(|| anyhow!("общие ключи вписывает админ"))?;
        let mut c = self.roster.read().unwrap().config.as_ref().map(|c| c.config.clone()).unwrap_or(Config {
            faceit_key: String::new(),
            ts: 0,
            gif_key: String::new(),
        });
        f(&mut c);
        c.ts = now_ms().max(c.ts + 1);
        let signed = SignedConfig::issue(&admin, c);
        self.update_roster(|r| r.set_config(signed, &self.admin_pub));
        Ok(())
    }

    fn same_voice(&self, p: &Peer) -> bool {
        let mine = self.my_voice.read().unwrap();
        mine.is_some() && *mine == p.voice
    }

    /// Голосовой пакет всем участникам. Вызывается из звукового потока, не блокирует.
    pub fn broadcast_voice(&self, packet: Bytes) {
        for p in self.peers.read().unwrap().values() {
            if self.same_voice(p) {
                let _ = p.conn.send_datagram(packet.clone());
            }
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
                    voice_ms: sel.as_ref().and_then(|x| {
                        self.audio.voice_delay_ms(id.as_bytes()).map(|d| d + x.rtt().as_millis() as u32 / 2)
                    }),
                    relay: sel.map(|x| x.is_relay()).unwrap_or(true),
                    voice: p.voice.clone(),
                    game: p.game.clone(),
                    faceit: p.faceit.clone(),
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
            peers.insert(id, Peer { nick: nick.clone(), conn: conn.clone(), ctrl: tx.clone(), voice: None, game: None, faceit: None });
        }
        self.audio.add_peer(*id.as_bytes());
        let roster = self.roster.read().unwrap().clone();
        let _ = tx.send(Ctrl::Roster { roster });
        let _ = tx.send(self.presence());
        let _ = tx.send(Ctrl::Sync { have: self.store.have() });
        if let Some(p) = self.pranks.lock().unwrap().get(&id).cloned() {
            let _ = tx.send(Ctrl::Prank { p });
        }
        self.emit("members", self.members());

        // Приём голоса.
        let audio = self.audio.clone();
        let c2 = conn.clone();
        let me2 = self.clone();
        let voice = tokio::spawn(async move {
            while let Ok(d) = c2.read_datagram().await {
                // Голос только от тех, кто в том же голосовом канале.
                let ok = me2.peers.read().unwrap().get(&id).is_some_and(|p| me2.same_voice(p));
                if ok && d.len() > 4 {
                    let seq = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
                    audio.push_packet(id.as_bytes(), seq, d.slice(4..));
                }
            }
        });

        // Запросы файлов приходят отдельными потоками.
        let me3 = self.clone();
        let c3 = conn.clone();
        let files = tokio::spawn(async move {
            while let Ok((send, recv)) = c3.accept_bi().await {
                let n = me3.clone();
                tokio::spawn(async move {
                    let _ = n.serve_blob(id, send, recv).await;
                });
            }
        });

        loop {
            match read_frame(recv).await {
                Ok(Ctrl::Roster { roster }) => {
                    self.update_roster(|r| r.merge(roster, &self.admin_pub));
                }
                Ok(Ctrl::Chat { m }) => self.accept_msg(m, &id),
                Ok(Ctrl::Sync { have }) => {
                    let msgs = self.store.missing_for(&have, |g| self.in_group(g, &id), 2000);
                    let groups = self.store.groups().into_iter().filter(|g| g.group.members.contains(&id)).collect();
                    let _ = tx.send(Ctrl::SyncData { msgs, groups });
                }
                Ok(Ctrl::SyncData { msgs, groups }) => {
                    let mut changed = false;
                    for g in groups {
                        changed |= self.store.accept_group(&g);
                    }
                    if changed {
                        self.emit("groups", self.groups());
                    }
                    for m in msgs {
                        self.accept_msg(m, &id);
                    }
                }
                Ok(Ctrl::Group { g }) => {
                    if self.store.accept_group(&g) {
                        self.share_group(&g, Some(&id));
                        self.emit("groups", self.groups());
                    }
                }
                Ok(Ctrl::Summon { id, group, game }) => {
                    if self.in_group(&group, &id_of(&conn)) && self.in_group(&group, &self.me()) {
                        let group_name = self.groups().into_iter().find(|g| g.id == group).map(|g| g.name).unwrap_or_default();
                        let nick = self.nick_of(&id_of(&conn));
                        self.emit(
                            "summon",
                            serde_json::json!({
                                "id": id.chars().take(64).collect::<String>(),
                                "from": id_of(&conn).to_string(),
                                "nick": nick,
                                "group": group,
                                "group_name": group_name,
                                "game": game.map(|g| g.chars().take(40).collect::<String>()),
                            }),
                        );
                    }
                }
                Ok(Ctrl::Prank { p }) => self.receive_prank(p, conn).await,
                Ok(Ctrl::PrankFired) => {
                    let who = id_of(conn);
                    if self.is_admin() && self.pranks.lock().unwrap().get(&who).is_some_and(|p| p.prank.active) {
                        self.prank_fired.lock().unwrap().insert(who);
                        let nick = self.nick_of(&who);
                        crate::tlog!("[прикол] {nick} попался");
                        self.emit("toast", format!("{nick} попался на прикол"));
                        let auto = self.pranks.lock().unwrap().get(&who).is_some_and(|p| p.prank.auto_remove);
                        if auto {
                            if let Some(admin) = self.admin_key.read().unwrap().clone() {
                                self.clear_prank_key(&admin, who);
                            }
                        }
                        self.emit("pranks", self.pranks_view());
                    }
                }
                Ok(Ctrl::BugReport { text, log }) => {
                    if self.is_admin() {
                        let nick = self.nick_of(&id_of(&conn));
                        let log: String = log.chars().take(600_000).collect();
                        self.emit("bug-report", serde_json::json!({ "nick": nick, "text": text, "log": log }));
                    }
                }
                Ok(Ctrl::SummonReply { yes, .. }) => {
                    let nick = self.nick_of(&id_of(&conn));
                    self.emit("summon-reply", serde_json::json!({ "nick": nick, "yes": yes }));
                }
                Ok(Ctrl::Presence { voice, game, faceit }) => {
                    let mine = self.voice_group();
                    if let Some(p) = self.peers.write().unwrap().get_mut(&id) {
                        let voice = voice.filter(|v| v.len() <= 64);
                        // Звук «зашёл/вышел», если это мой голосовой канал.
                        if mine.is_some() && p.voice != voice {
                            if voice == mine {
                                self.audio.cue(Cue::Join);
                                crate::tlog!("[голос] {} зашёл в канал", p.nick);
                            } else if p.voice == mine {
                                self.audio.cue(Cue::Leave);
                                crate::tlog!("[голос] {} вышел из канала", p.nick);
                            }
                        }
                        p.voice = voice;
                        p.game = game.filter(|g| g.name.chars().count() <= 40);
                        p.faceit = faceit.filter(|f| f.nick.len() <= 32 && f.last5.len() <= 5);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }

        voice.abort();
        files.abort();
        let removed_voice = {
            let mut peers = self.peers.write().unwrap();
            match peers.get(&id) {
                Some(p) if p.conn.stable_id() == conn.stable_id() => Some(peers.remove(&id).and_then(|p| p.voice)),
                _ => None,
            }
        };
        if let Some(v) = &removed_voice {
            crate::tlog!("[сеть] {nick} отключился");
            if v.is_some() && *v == self.voice_group() {
                self.audio.cue(Cue::Leave);
            }
            self.audio.remove_peer(id.as_bytes());
            self.emit("members", self.members());
            self.redial.notify_one();
        }
        Ok(())
    }
}

fn load_json<T: serde::de::DeserializeOwned>(p: &std::path::Path) -> Option<T> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn save_json(p: &std::path::Path, v: &impl Serialize) {
    if let Ok(b) = serde_json::to_vec(v) {
        let _ = std::fs::write(p, b);
    }
}

fn clean_key(k: &str) -> String {
    k.trim().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(100).collect()
}

fn id_of(conn: &Connection) -> PublicKey {
    conn.remote_id()
}

/// Ссылки на гифки принимаем только с серверов Tenor: иначе по ссылке можно было бы следить за друзьями.
pub fn allowed_gif_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split('/').next().unwrap_or("");
    url.len() < 500 && (host == "media.tenor.com" || host.ends_with(".tenor.com") || host == "tenor.com")
}

async fn request_blob(conn: &Connection, hash: &str, gid: &str) -> Result<Vec<u8>> {
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(&serde_json::to_vec(&(hash, gid))?).await?;
    send.finish()?;
    let mut len = [0u8; 8];
    recv.read_exact(&mut len).await?;
    let len = u64::from_be_bytes(len);
    if len == 0 {
        bail!("у этого участника файла нет");
    }
    if len > blobs::MAX_FILE {
        bail!("слишком большой файл");
    }
    let mut buf = vec![0u8; len as usize];
    recv.read_exact(&mut buf).await?;
    Ok(buf)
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
