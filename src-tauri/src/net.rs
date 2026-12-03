//! Сеть: iroh endpoint, подключение по тикету, сообщения и голос между участниками.
//!
//! Протокол одного соединения (ALPN `tuman/0`):
//! - один двунаправленный поток для управления: кадры `u32 длина + JSON` (`Ctrl`);
//! - QUIC datagram для голоса: `u32 номер пакета (BE) + пакет Opus`.
//!
//! Шаг 6 добавит проверку сертификата участника на каждом соединении.
//! Сейчас подключиться может любой, у кого есть тикет.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use bytes::Bytes;
use iroh::{
    endpoint::{presets, Connection, RecvStream, SendStream},
    Endpoint, EndpointAddr, EndpointId, SecretKey,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::audio::Audio;

const ALPN: &[u8] = b"tuman/0";
const TICKET_PREFIX: &str = "TUMAN1-";
const MAX_FRAME: usize = 64 * 1024;

/// Управляющие сообщения внутри соединения.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Ctrl {
    Hello { nick: String },
    Chat { text: String, ts: u64 },
}

/// То, что уходит в интерфейс.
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

struct Peer {
    nick: String,
    conn: Connection,
    ctrl: mpsc::UnboundedSender<Ctrl>,
}

/// Куда сеть сообщает о событиях (в приложении это окно, в тесте просто список).
pub type EventSink = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

pub struct Net {
    endpoint: Endpoint,
    peers: RwLock<HashMap<EndpointId, Peer>>,
    nick: RwLock<String>,
    audio: Arc<Audio>,
    events: EventSink,
}

/// Ключ устройства: создаётся при первом запуске, лежит в папке данных, никуда не отправляется.
fn load_or_create_key(dir: &PathBuf) -> Result<SecretKey> {
    let path = dir.join("device.key");
    if let Ok(bytes) = std::fs::read(&path) {
        let arr: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!("файл ключа повреждён"))?;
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

impl Net {
    pub async fn start(events: EventSink, data_dir: PathBuf, nick: String, audio: Arc<Audio>) -> Result<Arc<Self>> {
        let key = load_or_create_key(&data_dir)?;
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(key)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .context("не удалось открыть сетевой порт")?;

        let net = Arc::new(Self {
            endpoint,
            peers: RwLock::new(HashMap::new()),
            nick: RwLock::new(nick),
            audio,
            events,
        });

        // Входящие соединения.
        let n = net.clone();
        tokio::spawn(async move {
            while let Some(incoming) = n.endpoint.accept().await {
                let n = n.clone();
                tokio::spawn(async move {
                    let res: Result<()> = async {
                        let conn = incoming.await?;
                        let (send, recv) = conn.accept_bi().await?;
                        n.run_peer(conn, send, recv).await
                    }
                    .await;
                    if let Err(e) = res {
                        eprintln!("[net] входящее соединение: {e:#}");
                    }
                });
            }
        });

        // Раз в 200 мс: кто говорит; пинг обновляется вместе с этим.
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

    pub fn peer_count(&self) -> usize {
        self.peers.read().unwrap().len()
    }

    pub fn id(&self) -> String {
        self.endpoint.id().to_string()
    }

    pub fn nick(&self) -> String {
        self.nick.read().unwrap().clone()
    }

    pub fn set_nick(&self, nick: String) {
        *self.nick.write().unwrap() = nick.clone();
        for p in self.peers.read().unwrap().values() {
            let _ = p.ctrl.send(Ctrl::Hello { nick: nick.clone() });
        }
    }

    /// Тикет для друга: адрес этого компа (ключ, релей, IP), упакованный в одну строку.
    pub async fn ticket(&self) -> Result<String> {
        // Ждём, пока endpoint узнает свои адреса и подключится к релею (не дольше 10 сек).
        let _ = tokio::time::timeout(Duration::from_secs(10), self.endpoint.online()).await;
        let addr = self.endpoint.addr();
        let json = serde_json::to_vec(&addr)?;
        Ok(format!("{TICKET_PREFIX}{}", data_encoding::BASE64URL_NOPAD.encode(&json)))
    }

    pub async fn connect(self: &Arc<Self>, ticket: &str) -> Result<()> {
        let raw = ticket
            .trim()
            .strip_prefix(TICKET_PREFIX)
            .ok_or_else(|| anyhow!("это не код Тумана"))?;
        let json = data_encoding::BASE64URL_NOPAD
            .decode(raw.as_bytes())
            .map_err(|_| anyhow!("код повреждён, скопируй его ещё раз целиком"))?;
        let addr: EndpointAddr = serde_json::from_slice(&json).map_err(|_| anyhow!("код повреждён"))?;
        if addr.id == self.endpoint.id() {
            bail!("это твой собственный код");
        }
        if self.peers.read().unwrap().contains_key(&addr.id) {
            bail!("уже подключено");
        }
        let conn = tokio::time::timeout(Duration::from_secs(20), self.endpoint.connect(addr, ALPN))
            .await
            .map_err(|_| anyhow!("друг не отвечает: проверь, что у него запущен Туман"))??;
        let (send, recv) = conn.open_bi().await?;
        let n = self.clone();
        tokio::spawn(async move {
            if let Err(e) = n.run_peer(conn, send, recv).await {
                eprintln!("[net] исходящее соединение: {e:#}");
            }
        });
        Ok(())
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

    async fn run_peer(self: Arc<Self>, conn: Connection, mut send: SendStream, mut recv: RecvStream) -> Result<()> {
        let id = conn.remote_id();
        let (tx, mut rx) = mpsc::unbounded_channel::<Ctrl>();
        // Своё приветствие пишем сразу: поток в QUIC появляется у друга
        // только после первых байт, иначе обе стороны ждут друг друга.
        write_frame(&mut send, &Ctrl::Hello { nick: self.nick() }).await?;

        // Первое сообщение от друга: его ник.
        let nick = match tokio::time::timeout(Duration::from_secs(10), read_frame(&mut recv)).await?? {
            Ctrl::Hello { nick } => nick,
            _ => bail!("ожидалось приветствие"),
        };

        {
            let mut peers = self.peers.write().unwrap();
            if let Some(old) = peers.remove(&id) {
                old.conn.close(0u32.into(), b"replaced");
            }
            peers.insert(id, Peer { nick: nick.clone(), conn: conn.clone(), ctrl: tx });
        }
        self.audio.add_peer(*id.as_bytes());
        self.emit("toast", format!("{nick} подключился"));

        // Отправка управляющих сообщений.
        let writer = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write_frame(&mut send, &msg).await.is_err() {
                    break;
                }
            }
        });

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

        // Приём управляющих сообщений, пока соединение живо.
        loop {
            match read_frame(&mut recv).await {
                Ok(Ctrl::Hello { nick }) => {
                    if let Some(p) = self.peers.write().unwrap().get_mut(&id) {
                        p.nick = nick;
                    }
                }
                Ok(Ctrl::Chat { text, ts }) => {
                    let nick = self.peers.read().unwrap().get(&id).map(|p| p.nick.clone()).unwrap_or_default();
                    self.emit("chat", ChatView { from: id.to_string(), nick, text, ts, mine: false });
                }
                Err(_) => break,
            }
        }

        writer.abort();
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
            self.emit("toast", format!("{nick} отключился"));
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
