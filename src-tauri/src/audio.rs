//! Звук: микрофон → Opus → сеть, сеть → буфер против рывков → Opus → микшер → наушники.
//!
//! Внутри всё в 48 кГц моно. Если устройство работает на другой частоте или в стерео,
//! звук переводится на входе и на выходе.
//!
//! cpal-потоки на Windows нельзя передавать между потоками, поэтому ими владеет
//! отдельный поток `tuman-audio`, а команды ему идут через канал.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Result};
use bytes::Bytes;
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
};
use serde::Serialize;

pub const RATE: u32 = 48_000;
/// 20 мс при 48 кГц.
/// 10 мс при 48 кГц. Меньше кусок = меньше задержка (было 20 мс).
pub const FRAME: usize = 480;
pub const FRAME_MS: u32 = 10;
/// Режим задержки: 0 минимальная (как TeamSpeak), 1 обычная, 2 устойчивая (плохой интернет).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Latency {
    #[default]
    Min,
    Normal,
    Stable,
}

impl Latency {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Latency::Normal,
            2 => Latency::Stable,
            _ => Latency::Min,
        }
    }
    /// Минимальный запас против рывков, в кадрах по 10 мс.
    fn base_frames(self) -> usize {
        match self {
            Latency::Min => 1,
            Latency::Normal => 3,
            Latency::Stable => 6,
        }
    }
}

/// Больше этого запас не растёт даже при очень плохой сети (150 мс).
const JITTER_CAP: usize = 15;
const SPEAKING_HOLD: Duration = Duration::from_millis(300);

type VoiceSink = Arc<dyn Fn(Bytes) + Send + Sync>;

/// Шумодав: 0 выкл, 1 слабый, 2 средний, 3 сильный.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Noise {
    Off,
    Low,
    #[default]
    Mid,
    High,
}

impl Noise {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Noise::Off,
            1 => Noise::Low,
            3 => Noise::High,
            _ => Noise::Mid,
        }
    }
    /// Насколько сильно подмешивать очищенный звук (0 = как есть, 1 = только очищенный).
    fn strength(self) -> f32 {
        match self {
            Noise::Off => 0.0,
            Noise::Low => 0.6,
            Noise::Mid => 0.85,
            Noise::High => 1.0,
        }
    }
    /// Порог «это голос» для режима «По голосу».
    fn vad_threshold(self) -> f32 {
        match self {
            Noise::Off | Noise::Low => 0.5,
            Noise::Mid => 0.7,
            Noise::High => 0.85,
        }
    }
}

/// «Проверить себя»: 3 секунды записи, потом проигрывание себе.
const TEST_SAMPLES: usize = RATE as usize * 3;
enum MicTest {
    Idle,
    Recording(Vec<f32>),
    Playing(VecDeque<f32>),
}

/// После того как голос стих, микрофон держится ещё 300 мс, чтобы не обрубать концы слов.
const VAD_HANG_FRAMES: u32 = 30;

/// Звук одного друга.
struct PeerAudio {
    jitter: BTreeMap<u32, Bytes>,
    next_seq: Option<u32>,
    buffering: bool,
    decoder: opus::Decoder,
    last_packet: Option<Instant>,
    volume: f32,
    space: Spatial,
    /// Насколько неровно приходят пакеты, мс (сглаженное). По нему подстраивается запас.
    jitter_ms: f32,
    last_arrival: Option<Instant>,
    /// Текущий запас против рывков, кадров
    target: usize,
    /// Раскодированный звук, который ещё не проигран (старые версии шлют куски по 20 мс)
    pending: VecDeque<f32>,
    dec_buf: Vec<f32>,
}

/// Объёмный звук (SPEC 3.2): панорама равной мощности, задержка до 0,6 мс между ушами,
/// лёгкое приглушение для «сзади». Без HRTF и без видеокарты.
#[derive(Default)]
struct Spatial {
    /// Прошлые сэмплы для задержки дальнего уха
    hist: [f32; 32],
    lp: f32,
}

/// Направление 0..8: 0 спереди, 2 справа, 4 сзади, 6 слева (по часовой стрелке через 45°).
pub const NO_POSITION: u8 = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cue {
    Join,
    Leave,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

impl Cue {
    pub const ALL: [Cue; 6] = [Cue::Join, Cue::Leave, Cue::Mute, Cue::Unmute, Cue::Deafen, Cue::Undeafen];
    pub fn id(self) -> &'static str {
        match self {
            Cue::Join => "join",
            Cue::Leave => "leave",
            Cue::Mute => "mute",
            Cue::Unmute => "unmute",
            Cue::Deafen => "deafen",
            Cue::Undeafen => "undeafen",
        }
    }
    pub fn from_id(s: &str) -> Option<Cue> {
        Cue::ALL.into_iter().find(|c| c.id() == s)
    }
}
const MAX_ITD: f32 = 0.0006 * RATE as f32;

impl Spatial {
    /// Разложить моно-кадр друга по ушам и добавить в микс.
    fn render(&mut self, pos: u8, gain: f32, input: &[f32], l: &mut [f32], r: &mut [f32]) {
        if pos == NO_POSITION {
            for i in 0..input.len() {
                l[i] += input[i] * gain;
                r[i] += input[i] * gain;
            }
            return;
        }
        let az = pos as f32 * std::f32::consts::FRAC_PI_4;
        let pan = az.sin(); // -1 слева .. +1 справа
        let ang = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        let (gl, gr) = (ang.cos() * gain, ang.sin() * gain);
        let delay = (pan.abs() * MAX_ITD).round() as usize;
        let behind = az.cos() < -0.1;
        let n = input.len();
        for i in 0..n {
            let mut x = input[i];
            if behind {
                self.lp += 0.35 * (x - self.lp);
                x = self.lp * 0.9;
            }
            // Дальнее ухо слышит тот же звук на `delay` сэмплов позже.
            let late = if delay == 0 {
                x
            } else if i >= delay {
                let j = i - delay;
                if behind { input[j] * 0.9 } else { input[j] }
            } else {
                self.hist[32 - delay + i]
            };
            if pan >= 0.0 {
                r[i] += x * gr;
                l[i] += late * gl;
            } else {
                l[i] += x * gl;
                r[i] += late * gr;
            }
        }
        let tail = &input[n.saturating_sub(32)..];
        self.hist[32 - tail.len()..].copy_from_slice(tail);
    }
}

/// Кольцевой буфер клипов: последние N секунд итогового микса (16 бит, чтобы влезало в 3 МБ).
struct ClipRing {
    buf: VecDeque<i16>,
    cap: usize,
}

impl ClipRing {
    fn push(&mut self, frame: &[f32]) {
        for &s in frame {
            if self.buf.len() >= self.cap {
                self.buf.pop_front();
            }
            self.buf.push_back((s.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
    }
}

impl PeerAudio {
    fn new() -> Result<Self> {
        Ok(Self {
            jitter: BTreeMap::new(),
            next_seq: None,
            buffering: true,
            decoder: opus::Decoder::new(RATE, opus::Channels::Mono)?,
            last_packet: None,
            volume: 1.0,
            space: Spatial::default(),
            jitter_ms: 0.0,
            last_arrival: None,
            target: 1,
            pending: VecDeque::new(),
            dec_buf: vec![0.0; 5760],
        })
    }

    fn push(&mut self, seq: u32, payload: Bytes) {
        if let Some(next) = self.next_seq {
            if !self.buffering && seq < next {
                return; // опоздал, уже проиграли это место
            }
        }
        self.jitter.insert(seq, payload);
        let now = Instant::now();
        // Неровность прихода: насколько промежуток между пакетами отличается от 10 мс.
        // Паузы в речи (больше 200 мс) не считаем.
        if let Some(prev) = self.last_arrival {
            let gap = now.duration_since(prev).as_secs_f32() * 1000.0;
            if gap < 200.0 {
                let d = (gap - FRAME_MS as f32).abs();
                self.jitter_ms = self.jitter_ms * 0.97 + d * 0.03;
            }
        }
        self.last_arrival = Some(now);
        self.last_packet = Some(now);
        // Защита от бесконечного роста, если вывод звука стоит.
        while self.jitter.len() > 50 {
            self.jitter.pop_first();
        }
    }

    /// Запас против рывков: минимум по режиму + столько, сколько требует неровность сети.
    fn update_target(&mut self, mode: Latency) {
        let extra = (self.jitter_ms * 2.0 / FRAME_MS as f32).ceil() as usize;
        self.target = (mode.base_frames() + extra).clamp(mode.base_frames(), JITTER_CAP);
    }

    /// Задержка буфера сейчас, мс.
    fn buffer_ms(&self) -> u32 {
        self.target as u32 * FRAME_MS
    }

    /// Достать следующие 10 мс. `false`, если сейчас этому человеку нечего играть.
    fn pull(&mut self, out: &mut [f32; FRAME], mode: Latency) -> bool {
        // Остаток длинного куска от прошлого раза.
        if self.pending.len() >= FRAME {
            for (o, s) in out.iter_mut().zip(self.pending.drain(..FRAME)) {
                *o = s;
            }
            return true;
        }
        self.update_target(mode);
        if self.buffering {
            if self.jitter.len() < self.target {
                return false;
            }
            self.buffering = false;
            self.next_seq = self.jitter.keys().next().copied();
        }
        // Накопилось лишнее (сеть притормозила, потом выплюнула пачку): догоняем,
        // иначе задержка так и останется большой.
        if self.jitter.len() > self.target + 3 {
            while self.jitter.len() > self.target {
                self.jitter.pop_first();
            }
            self.next_seq = self.jitter.keys().next().copied();
        }
        let Some(seq) = self.next_seq else {
            self.buffering = true;
            return false;
        };
        let decoded = if let Some(pkt) = self.jitter.remove(&seq) {
            self.decoder.decode_float(&pkt, &mut self.dec_buf, false)
        } else if self.jitter.is_empty() {
            // Человек замолчал или сеть встала: ждём новую порцию.
            self.buffering = true;
            return false;
        } else {
            // Пакет потерялся: Opus сам «дорисует» кусок.
            self.decoder.decode_float(&[], &mut self.dec_buf[..FRAME], false)
        };
        self.next_seq = Some(seq.wrapping_add(1));
        let Ok(n) = decoded else { return false };
        if n < FRAME {
            return false;
        }
        out.copy_from_slice(&self.dec_buf[..FRAME]);
        // Кусок длиннее 10 мс (друг на старой версии): остаток сыграем в следующий раз.
        self.pending.extend(self.dec_buf[FRAME..n].iter().copied());
        true
    }
}

/// Общее состояние, которое видят и звуковые колбэки, и сеть, и интерфейс.
struct Shared {
    ptt: AtomicBool,
    open_mic: AtomicBool,
    muted: AtomicBool,
    deafened: AtomicBool,
    transmitting: AtomicBool,
    in_voice: AtomicBool,
    latency: AtomicU8,
    /// Устройство пропало или сменилось: звуковой поток надо пересоздать
    restart: AtomicBool,
    /// Громкость микрофона для индикатора, 0..1 (f32 в битах)
    mic_level: AtomicU32,
    /// Автогромкость микрофона
    agc: AtomicBool,
    /// Звуки событий (вход, выход, микрофон): только себе
    cues: Mutex<VecDeque<f32>>,
    cues_on: AtomicBool,
    /// Свои звуки событий (например, голосом «Микрофон выключен»)
    custom_cues: Mutex<HashMap<Cue, Vec<f32>>>,
    noise: AtomicU8,
    test: Mutex<MicTest>,
    volumes: Mutex<HashMap<[u8; 32], f32>>,
    peers: Mutex<HashMap<[u8; 32], PeerAudio>>,
    sink: OnceLock<VoiceSink>,
    clip: Mutex<ClipRing>,
    /// Мой голос, ушедший друзьям: попадает в клип вместе с остальными
    mine_for_clip: Mutex<VecDeque<f32>>,
    /// Саундборд: то, что уходит друзьям, и то, что слышу я
    board_tx: Mutex<VecDeque<f32>>,
    board_local: Mutex<VecDeque<f32>>,
    /// Громкость саундборда, f32 в битах
    board_gain: AtomicU32,
    spatial_on: AtomicBool,
    positions: Mutex<HashMap<[u8; 32], u8>>,
}

impl Shared {
    fn testing(&self) -> bool {
        matches!(*self.test.lock().unwrap(), MicTest::Recording(_))
    }
}

/// Обработка микрофона по кадрам 20 мс: шумодав → решение «передавать или нет» → Opus.
/// Отдельно от cpal, чтобы проверять тестами без настоящего микрофона.
/// Кодировщик под режим задержки.
/// Минимальная: Opus «низкая задержка» (без заглядывания вперёд), 48 кбит/с, чистый голос.
/// Обычная и устойчивая: режим для голоса с защитой от потерь (FEC), 32 кбит/с.
fn make_encoder(mode: Latency) -> Result<opus::Encoder> {
    Ok(match mode {
        Latency::Min => {
            let mut e = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::LowDelay)?;
            e.set_bitrate(opus::Bitrate::Bits(48_000))?;
            e
        }
        _ => {
            let mut e = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip)?;
            e.set_bitrate(opus::Bitrate::Bits(32_000))?;
            e.set_inband_fec(true)?;
            e.set_packet_loss_perc(5)?;
            e
        }
    })
}

pub struct MicChain {
    denoise: Box<nnnoiseless::DenoiseState<'static>>,
    enc: opus::Encoder,
    enc_mode: Latency,
    seq: u32,
    hang: u32,
    /// Автогромкость: средняя громкость речи и текущее усиление
    agc_env: f32,
    agc_gain: f32,
    packet: [u8; 1500],
    half_in: [f32; nnnoiseless::FRAME_SIZE],
    half_out: [f32; nnnoiseless::FRAME_SIZE],
}

impl MicChain {
    pub fn new() -> Result<Self> {
        Ok(Self {
            denoise: nnnoiseless::DenoiseState::new(),
            enc: make_encoder(Latency::Min)?,
            enc_mode: Latency::Min,
            seq: 0,
            hang: 0,
            agc_env: 0.0,
            agc_gain: 1.0,
            packet: [0; 1500],
            half_in: [0.0; nnnoiseless::FRAME_SIZE],
            half_out: [0.0; nnnoiseless::FRAME_SIZE],
        })
    }

    /// Обработать 20 мс. Вернёт голосовой пакет, если сейчас нужно передавать.
    fn process(&mut self, sh: &Shared, frame: &mut [f32]) -> Option<Bytes> {
        // Индикатор громкости: считаем всегда, это почти ничего не стоит.
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / frame.len().max(1) as f32).sqrt();
        let level = ((20.0 * rms.max(1e-5).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
        let prev = f32::from_bits(sh.mic_level.load(Ordering::Relaxed));
        // Быстро вверх, плавно вниз: так индикатор не дёргается.
        let shown = if level > prev { level } else { prev * 0.9 + level * 0.1 };
        sh.mic_level.store(shown.to_bits(), Ordering::Relaxed);

        let voice_mode = sh.open_mic.load(Ordering::Relaxed);
        let silent = sh.muted.load(Ordering::Relaxed)
            || sh.deafened.load(Ordering::Relaxed)
            || !sh.in_voice.load(Ordering::Relaxed);
        let testing = sh.testing();
        let ptt = sh.ptt.load(Ordering::Relaxed);
        let noise = Noise::from_u8(sh.noise.load(Ordering::Relaxed));

        let board_active = !sh.board_tx.lock().unwrap().is_empty();
        if silent && board_active {
            sh.board_tx.lock().unwrap().clear();
        }

        // Ничего не нужно: не тратим процессор на шумодав.
        if !testing && (silent || (!voice_mode && !ptt && !board_active)) {
            self.hang = 0;
            sh.transmitting.store(false, Ordering::Relaxed);
            return None;
        }

        let mut vad = 0f32;
        if noise != Noise::Off || voice_mode {
            let k = noise.strength();
            for half in frame.chunks_mut(nnnoiseless::FRAME_SIZE) {
                for (d, s) in self.half_in.iter_mut().zip(half.iter()) {
                    *d = s * 32767.0;
                }
                vad = vad.max(self.denoise.process_frame(&mut self.half_out, &self.half_in));
                if k > 0.0 {
                    for (s, d) in half.iter_mut().zip(self.half_out.iter()) {
                        *s = *s * (1.0 - k) + (d / 32767.0) * k;
                    }
                }
            }
        }

        let gate = if voice_mode {
            if vad >= noise.vad_threshold() {
                self.hang = VAD_HANG_FRAMES;
            }
            if self.hang > 0 {
                self.hang -= 1;
                true
            } else {
                false
            }
        } else {
            ptt
        };

        if testing {
            let mut t = sh.test.lock().unwrap();
            if let MicTest::Recording(buf) = &mut *t {
                // В режиме «По голосу» в проверку попадает только то, что ушло бы друзьям.
                if voice_mode && !gate {
                    buf.extend(std::iter::repeat_n(0.0, frame.len()));
                } else {
                    buf.extend_from_slice(frame);
                }
                if buf.len() >= TEST_SAMPLES {
                    let rec = std::mem::take(buf);
                    *t = MicTest::Playing(rec.into());
                }
            }
            // Во время проверки друзьям ничего не уходит.
            sh.transmitting.store(false, Ordering::Relaxed);
            return None;
        }

        // Автогромкость: тихий голос подтягиваем до нормального уровня (до 4 раз).
        // Подстраиваемся только на речи, чтобы не раздувать тишину и шум.
        if sh.agc.load(Ordering::Relaxed) && gate {
            let r = (frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32).sqrt();
            if r > 0.003 {
                self.agc_env = if self.agc_env == 0.0 { r } else { self.agc_env * 0.98 + r * 0.02 };
                let want = (0.08 / self.agc_env).clamp(0.7, 4.0);
                self.agc_gain += (want - self.agc_gain) * 0.05;
            }
            if (self.agc_gain - 1.0).abs() > 0.01 {
                for s in frame.iter_mut() {
                    *s = (*s * self.agc_gain).clamp(-0.98, 0.98);
                }
            }
        }

        // Голос молчит, а звук саундборда играет: передаём только его.
        if !gate && board_active {
            frame.fill(0.0);
        }
        let tx = !silent && (gate || board_active);
        // Саундборд подмешивается в обход шумодава, иначе он бы его «съел».
        if tx && board_active {
            let g = f32::from_bits(sh.board_gain.load(Ordering::Relaxed));
            let mut q = sh.board_tx.lock().unwrap();
            for s in frame.iter_mut() {
                match q.pop_front() {
                    Some(b) => *s = (*s + b * g).clamp(-1.0, 1.0),
                    None => break,
                }
            }
        }
        sh.transmitting.store(tx && gate, Ordering::Relaxed);
        if !tx {
            return None;
        }
        {
            let mut m = sh.mine_for_clip.lock().unwrap();
            if m.len() < RATE as usize {
                m.extend(frame.iter().copied());
            }
        }
        let mode = Latency::from_u8(sh.latency.load(Ordering::Relaxed));
        if mode != self.enc_mode {
            if let Ok(e) = make_encoder(mode) {
                self.enc = e;
                self.enc_mode = mode;
            }
        }
        self.packet[..4].copy_from_slice(&self.seq.to_be_bytes());
        let n = self.enc.encode_float(frame, &mut self.packet[4..]).ok()?;
        self.seq = self.seq.wrapping_add(1);
        Some(Bytes::copy_from_slice(&self.packet[..4 + n]))
    }
}

enum Cmd {
    SetDevices {
        input: Option<String>,
        output: Option<String>,
        reply: mpsc::Sender<Result<()>>,
    },
}

pub struct Audio {
    shared: Arc<Shared>,
    cmd: Mutex<mpsc::Sender<Cmd>>,
}

#[derive(Serialize)]
pub struct Devices {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

impl Audio {
    pub fn new() -> Arc<Self> {
        let shared = Arc::new(Shared {
            ptt: AtomicBool::new(false),
            open_mic: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            transmitting: AtomicBool::new(false),
            in_voice: AtomicBool::new(true),
            latency: AtomicU8::new(0),
            restart: AtomicBool::new(false),
            mic_level: AtomicU32::new(0),
            agc: AtomicBool::new(true),
            cues: Mutex::new(VecDeque::new()),
            cues_on: AtomicBool::new(true),
            custom_cues: Mutex::new(HashMap::new()),
            noise: AtomicU8::new(2),
            test: Mutex::new(MicTest::Idle),
            volumes: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            clip: Mutex::new(ClipRing { buf: VecDeque::new(), cap: RATE as usize * 30 }),
            mine_for_clip: Mutex::new(VecDeque::new()),
            board_tx: Mutex::new(VecDeque::new()),
            board_local: Mutex::new(VecDeque::new()),
            board_gain: AtomicU32::new(0.8f32.to_bits()),
            spatial_on: AtomicBool::new(false),
            positions: Mutex::new(HashMap::new()),
            sink: OnceLock::new(),
        });
        let (tx, rx) = mpsc::channel::<Cmd>();
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("tuman-audio".into())
            .spawn(move || audio_thread(sh, rx))
            .expect("не удалось запустить звуковой поток");
        Arc::new(Self { shared, cmd: Mutex::new(tx) })
    }

    /// Куда отдавать готовые голосовые пакеты (сеть).
    pub fn set_sink(&self, sink: VoiceSink) {
        let _ = self.shared.sink.set(sink);
    }

    pub fn set_devices(&self, input: Option<String>, output: Option<String>) -> Result<()> {
        let (reply, rx) = mpsc::channel();
        self.cmd
            .lock()
            .unwrap()
            .send(Cmd::SetDevices { input, output, reply })
            .map_err(|_| anyhow!("звуковой поток остановлен"))?;
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| anyhow!("звуковое устройство не отвечает"))?
    }

    pub fn set_ptt(&self, on: bool) {
        self.shared.ptt.store(on, Ordering::Relaxed);
    }
    pub fn set_open_mic(&self, on: bool) {
        self.shared.open_mic.store(on, Ordering::Relaxed);
    }
    pub fn set_muted(&self, on: bool) {
        self.shared.muted.store(on, Ordering::Relaxed);
    }
    pub fn set_deafened(&self, on: bool) {
        self.shared.deafened.store(on, Ordering::Relaxed);
    }
    // ---------- Клипы ----------

    /// Длина клипа: 15, 30 или 60 секунд.
    pub fn set_clip_seconds(&self, secs: u32) {
        let mut c = self.shared.clip.lock().unwrap();
        c.cap = RATE as usize * secs.clamp(5, 60) as usize;
        while c.buf.len() > c.cap {
            c.buf.pop_front();
        }
    }

    /// Сохранить последние секунды комнаты в Ogg Opus.
    pub fn save_clip(&self, path: &std::path::Path) -> Result<f32> {
        let pcm: Vec<f32> = self.shared.clip.lock().unwrap().buf.iter().map(|&s| s as f32 / 32767.0).collect();
        if pcm.len() < RATE as usize / 2 {
            return Err(anyhow!("пока нечего сохранять: клип пишется, только когда ты в голосе"));
        }
        let bytes = encode_ogg_opus(&pcm)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, bytes)?;
        Ok(pcm.len() as f32 / RATE as f32)
    }

    // ---------- Саундборд ----------

    /// Сыграть звук (48 кГц моно): друзьям и себе.
    pub fn play_board(&self, pcm: &[f32]) {
        let mut tx = self.shared.board_tx.lock().unwrap();
        let mut local = self.shared.board_local.lock().unwrap();
        tx.clear();
        local.clear();
        tx.extend(pcm.iter().copied());
        local.extend(pcm.iter().copied());
    }
    pub fn set_board_gain(&self, g: f32) {
        self.shared.board_gain.store(g.clamp(0.0, 1.5).to_bits(), Ordering::Relaxed);
    }

    // ---------- Объёмный звук ----------

    pub fn set_spatial(&self, on: bool) {
        self.shared.spatial_on.store(on, Ordering::Relaxed);
    }
    pub fn set_position(&self, id: [u8; 32], pos: u8) {
        self.shared.positions.lock().unwrap().insert(id, if pos < 8 { pos } else { NO_POSITION });
    }

    /// Не в голосовом канале: микрофон не обрабатывается и никуда не уходит.
    pub fn set_in_voice(&self, on: bool) {
        self.shared.in_voice.store(on, Ordering::Relaxed);
    }
    pub fn set_latency(&self, l: Latency) {
        self.shared.latency.store(l as u8, Ordering::Relaxed);
    }

    /// Примерная задержка голоса друга «изо рта в ухо» без сети, мс:
    /// его кусок 10 + шумодав 10 + его и мой буферы звуковой карты ~10+10 + мой запас против рывков.
    pub fn voice_delay_ms(&self, id: &[u8; 32]) -> Option<u32> {
        let peers = self.shared.peers.lock().unwrap();
        peers.get(id).map(|p| FRAME_MS + 10 + 20 + p.buffer_ms())
    }

    /// Короткий звук события, только себе в наушники.
    pub fn cue(&self, c: Cue) {
        if !self.shared.cues_on.load(Ordering::Relaxed) {
            return;
        }
        let mut q = self.shared.cues.lock().unwrap();
        if q.len() > RATE as usize * 2 {
            return; // не копим очередь звуков
        }
        if let Some(pcm) = self.shared.custom_cues.lock().unwrap().get(&c) {
            q.extend(pcm.iter().map(|x| x * 0.9));
            return;
        }
        let notes: &[f32] = match c {
            Cue::Join => &[660.0, 880.0],
            Cue::Leave => &[880.0, 587.0],
            Cue::Mute => &[392.0],
            Cue::Unmute => &[587.0],
            Cue::Deafen => &[392.0, 294.0],
            Cue::Undeafen => &[294.0, 392.0],
        };
        for &f in notes {
            let n = RATE as usize * 70 / 1000;
            for i in 0..n {
                let t = i as f32 / RATE as f32;
                // Плавно нарастает и затухает: без щелчков.
                let env = (i as f32 / 240.0).min(1.0) * (1.0 - i as f32 / n as f32);
                q.push_back((t * f * std::f32::consts::TAU).sin() * 0.12 * env);
            }
        }
    }
    /// Свой звук для события (уже раскодирован в 48 кГц моно) или None, чтобы вернуть сигнал.
    pub fn set_custom_cue(&self, c: Cue, pcm: Option<Vec<f32>>) {
        let mut m = self.shared.custom_cues.lock().unwrap();
        match pcm {
            Some(p) => {
                m.insert(c, p);
            }
            None => {
                m.remove(&c);
            }
        }
    }
    pub fn set_cues(&self, on: bool) {
        self.shared.cues_on.store(on, Ordering::Relaxed);
    }

    /// Громкость микрофона 0..1 для индикатора.
    pub fn mic_level(&self) -> f32 {
        f32::from_bits(self.shared.mic_level.load(Ordering::Relaxed))
    }
    pub fn set_agc(&self, on: bool) {
        self.shared.agc.store(on, Ordering::Relaxed);
    }

    pub fn set_noise(&self, n: Noise) {
        self.shared.noise.store(n as u8, Ordering::Relaxed);
    }
    /// «Проверить себя»: запись 3 сек, потом проигрывание. Повторный вызов начинает заново.
    pub fn start_mic_test(&self) {
        *self.shared.test.lock().unwrap() = MicTest::Recording(Vec::with_capacity(TEST_SAMPLES));
    }
    /// "" | "recording" | "playing"
    pub fn mic_test_state(&self) -> &'static str {
        match *self.shared.test.lock().unwrap() {
            MicTest::Idle => "",
            MicTest::Recording(_) => "recording",
            MicTest::Playing(_) => "playing",
        }
    }
    /// Громкость друга для меня: 0.0..=2.0 (0..200%).
    pub fn set_volume(&self, id: [u8; 32], v: f32) {
        let v = v.clamp(0.0, 2.0);
        self.shared.volumes.lock().unwrap().insert(id, v);
        if let Some(p) = self.shared.peers.lock().unwrap().get_mut(&id) {
            p.volume = v;
        }
    }
    pub fn is_muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }
    pub fn is_deafened(&self) -> bool {
        self.shared.deafened.load(Ordering::Relaxed)
    }
    pub fn is_transmitting(&self) -> bool {
        self.shared.transmitting.load(Ordering::Relaxed)
    }

    pub fn add_peer(&self, id: [u8; 32]) {
        if let Ok(mut p) = PeerAudio::new() {
            p.volume = self.shared.volumes.lock().unwrap().get(&id).copied().unwrap_or(1.0);
            self.shared.peers.lock().unwrap().insert(id, p);
        }
    }
    pub fn remove_peer(&self, id: &[u8; 32]) {
        self.shared.peers.lock().unwrap().remove(id);
    }
    pub fn push_packet(&self, id: &[u8; 32], seq: u32, payload: Bytes) {
        if let Some(p) = self.shared.peers.lock().unwrap().get_mut(id) {
            p.push(seq, payload);
        }
    }
    /// Для тестов: сколько пакетов лежит в буфере у этого человека.
    #[doc(hidden)]
    pub fn debug_buffered(&self, id: &[u8; 32]) -> usize {
        self.shared.peers.lock().unwrap().get(id).map(|p| p.jitter.len()).unwrap_or(0)
    }

    pub fn is_speaking(&self, id: &[u8; 32]) -> bool {
        self.shared
            .peers
            .lock()
            .unwrap()
            .get(id)
            .and_then(|p| p.last_packet)
            .is_some_and(|t| t.elapsed() < SPEAKING_HOLD)
    }

    pub fn list_devices() -> Devices {
        let host = cpal::default_host();
        let names = |it: Option<Vec<cpal::Device>>| -> Vec<String> {
            it.unwrap_or_default().iter().map(|d| d.to_string()).collect()
        };
        Devices {
            inputs: names(host.input_devices().ok().map(|i| i.collect())),
            outputs: names(host.output_devices().ok().map(|i| i.collect())),
        }
    }
}

fn audio_thread(shared: Arc<Shared>, rx: mpsc::Receiver<Cmd>) {
    // Потоки живут, пока лежат в этих переменных.
    let mut input: Option<Stream> = None;
    let mut output: Option<Stream> = None;
    let mut names: (Option<String>, Option<String>) = (None, None);
    let mut started = false;
    // Какие устройства «по умолчанию» были при запуске: если Windows переключит, пойдём следом.
    let mut defaults = default_names();

    let open = |input: &mut Option<Stream>, output: &mut Option<Stream>, names: &(Option<String>, Option<String>)| -> Result<()> {
        // Сначала закрываем старые потоки, потом открываем новые.
        drop(input.take());
        drop(output.take());
        *output = Some(build_output(&shared, names.1.as_deref())?);
        *input = Some(build_input(&shared, names.0.as_deref())?);
        Ok(())
    };

    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Cmd::SetDevices { input: in_name, output: out_name, reply }) => {
                names = (in_name, out_name);
                let res = open(&mut input, &mut output, &names);
                started = true;
                if let Err(e) = &res {
                    crate::tlog!("[audio] {e:#}");
                }
                defaults = default_names();
                let _ = reply.send(res);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !started {
                    continue;
                }
                let now = default_names();
                let follow_default = (names.0.is_none() && now.0 != defaults.0) || (names.1.is_none() && now.1 != defaults.1);
                let broken = shared.restart.swap(false, Ordering::Relaxed);
                if broken || follow_default || input.is_none() || output.is_none() {
                    crate::tlog!("[audio] перезапуск звука: {}", if broken { "устройство пропало" } else if follow_default { "сменилось устройство по умолчанию" } else { "повторная попытка" });
                    defaults = now;
                    // Выбранное устройство пропало: пока его нет, берём системное.
                    let res = open(&mut input, &mut output, &names).or_else(|_| open(&mut input, &mut output, &(None, None)));
                    if let Err(e) = res {
                        crate::tlog!("[audio] перезапуск не удался: {e:#}");
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn default_names() -> (Option<String>, Option<String>) {
    let host = cpal::default_host();
    (host.default_input_device().map(|d| d.to_string()), host.default_output_device().map(|d| d.to_string()))
}

/// Ошибка звукового потока: если устройство пропало или сменилось, просим перезапуск.
fn stream_error(shared: &Arc<Shared>, what: &str, e: cpal::Error) {
    use cpal::ErrorKind as K;
    match e.kind() {
        K::Xrun => {}
        K::DeviceNotAvailable | K::DeviceChanged | K::BackendError => {
            crate::tlog!("[audio] {what}: {e}, перезапускаю");
            shared.restart.store(true, Ordering::Relaxed);
        }
        _ => crate::tlog!("[audio] {what}: {e}"),
    }
}

fn find_device(input: bool, name: Option<&str>) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = name {
        let found = if input {
            host.input_devices()?.find(|d| d.to_string() == name)
        } else {
            host.output_devices()?.find(|d| d.to_string() == name)
        };
        if let Some(d) = found {
            return Ok(d);
        }
    }
    let d = if input { host.default_input_device() } else { host.default_output_device() };
    d.ok_or_else(|| anyhow!(if input { "не найден микрофон" } else { "не найдены наушники или колонки" }))
}

/// Простой линейный пересчёт частоты. Для голоса этого достаточно.
struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, prev: 0.0 }
    }
    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &x in input {
            while self.pos < 1.0 {
                out.push(self.prev + (x - self.prev) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = x;
        }
    }
}

/// Маленький буфер звуковой карты: 10 мс (по умолчанию бывает 20–40). Если устройство не умеет, как есть.
fn small_buffer(range: &cpal::SupportedBufferSize, rate: u32) -> cpal::BufferSize {
    let want = rate / 100;
    match range {
        cpal::SupportedBufferSize::Range { min, max } => cpal::BufferSize::Fixed(want.clamp(*min, *max)),
        cpal::SupportedBufferSize::Unknown => cpal::BufferSize::Fixed(want),
    }
}

fn build_input(shared: &Arc<Shared>, name: Option<&str>) -> Result<Stream> {
    let dev = find_device(true, name)?;
    let sup = dev.default_input_config()?;
    let mut cfg: StreamConfig = sup.config();
    cfg.buffer_size = small_buffer(sup.buffer_size(), cfg.sample_rate);
    crate::tlog!("[audio] микрофон: {dev} ({} Гц, {} кан.)", cfg.sample_rate, cfg.channels);
    let build = |cfg: StreamConfig| match sup.sample_format() {
        SampleFormat::F32 => input_stream::<f32>(&dev, cfg, shared.clone()),
        SampleFormat::I16 => input_stream::<i16>(&dev, cfg, shared.clone()),
        f => Err(anyhow!("микрофон отдаёт неподдерживаемый формат {f:?}")),
    };
    build(cfg.clone()).or_else(|e| {
        crate::tlog!("[audio] маленький буфер микрофона не принят ({e}), беру обычный");
        build(StreamConfig { buffer_size: cpal::BufferSize::Default, ..cfg })
    })
}

fn input_stream<T>(dev: &cpal::Device, cfg: StreamConfig, shared: Arc<Shared>) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    let mut resampler = Resampler::new(cfg.sample_rate, RATE);
    let mut mono: Vec<f32> = Vec::with_capacity(4096);
    let mut pcm: Vec<f32> = Vec::with_capacity(FRAME * 4);
    let mut chain = MicChain::new()?;
    let shared_err = shared.clone();

    let stream = dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _| {
            mono.clear();
            for frame in data.chunks(ch) {
                let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                mono.push(sum / ch as f32);
            }
            resampler.process(&mono, &mut pcm);
            let mut off = 0;
            while pcm.len() - off >= FRAME {
                let frame = &mut pcm[off..off + FRAME];
                if let Some(pkt) = chain.process(&shared, frame) {
                    if let Some(sink) = shared.sink.get() {
                        sink(pkt);
                    }
                }
                off += FRAME;
            }
            pcm.drain(..off);
        },
        {
            let sh = shared_err.clone();
            move |e| stream_error(&sh, "ошибка микрофона", e)
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

fn build_output(shared: &Arc<Shared>, name: Option<&str>) -> Result<Stream> {
    let dev = find_device(false, name)?;
    let sup = dev.default_output_config()?;
    let mut cfg: StreamConfig = sup.config();
    cfg.buffer_size = small_buffer(sup.buffer_size(), cfg.sample_rate);
    crate::tlog!("[audio] вывод: {dev} ({} Гц, {} кан.)", cfg.sample_rate, cfg.channels);
    let build = |cfg: StreamConfig| match sup.sample_format() {
        SampleFormat::F32 => output_stream::<f32>(&dev, cfg, shared.clone()),
        SampleFormat::I16 => output_stream::<i16>(&dev, cfg, shared.clone()),
        f => Err(anyhow!("устройство вывода ждёт неподдерживаемый формат {f:?}")),
    };
    build(cfg.clone()).or_else(|e| {
        crate::tlog!("[audio] маленький буфер вывода не принят ({e}), беру обычный");
        build(StreamConfig { buffer_size: cpal::BufferSize::Default, ..cfg })
    })
}

fn output_stream<T>(dev: &cpal::Device, cfg: StreamConfig, shared: Arc<Shared>) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let mut rs_l = Resampler::new(RATE, cfg.sample_rate);
    let mut rs_r = Resampler::new(RATE, cfg.sample_rate);
    let mut ready_l: Vec<f32> = Vec::with_capacity(8192);
    let mut ready_r: Vec<f32> = Vec::with_capacity(8192);
    let mut mix = Mixer::default();
    let shared_err = shared.clone();

    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            let frames = data.len() / ch;
            while ready_l.len() < frames {
                mix.next_frame(&shared);
                rs_l.process(&mix.l, &mut ready_l);
                rs_r.process(&mix.r, &mut ready_r);
            }
            for (i, frame) in data.chunks_mut(ch).enumerate() {
                let (l, r) = (ready_l[i].clamp(-1.0, 1.0), ready_r[i].clamp(-1.0, 1.0));
                match ch {
                    1 => frame[0] = T::from_sample((l + r) * 0.5),
                    _ => {
                        frame[0] = T::from_sample(l);
                        frame[1] = T::from_sample(r);
                        for x in frame.iter_mut().skip(2) {
                            *x = T::from_sample((l + r) * 0.5);
                        }
                    }
                }
            }
            ready_l.drain(..frames);
            ready_r.drain(..frames.min(ready_r.len()));
        },
        {
            let sh = shared_err.clone();
            move |e| stream_error(&sh, "ошибка вывода", e)
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

/// Сборка 20 мс того, что слышно в наушниках, плюс запись в клип.
struct Mixer {
    l: [f32; FRAME],
    r: [f32; FRAME],
    one: [f32; FRAME],
    clip: [f32; FRAME],
}

impl Default for Mixer {
    fn default() -> Self {
        Self { l: [0.0; FRAME], r: [0.0; FRAME], one: [0.0; FRAME], clip: [0.0; FRAME] }
    }
}

impl Mixer {
    fn next_frame(&mut self, sh: &Shared) {
        self.l.fill(0.0);
        self.r.fill(0.0);
        self.clip.fill(0.0);
        let deaf = sh.deafened.load(Ordering::Relaxed);
        let spatial = sh.spatial_on.load(Ordering::Relaxed);
        let mode = Latency::from_u8(sh.latency.load(Ordering::Relaxed));
        let positions = sh.positions.lock().map(|p| p.clone()).unwrap_or_default();
        if let Ok(mut peers) = sh.peers.lock() {
            for (id, p) in peers.iter_mut() {
                if p.pull(&mut self.one, mode) {
                    for (c, s) in self.clip.iter_mut().zip(self.one.iter()) {
                        *c += s;
                    }
                    if !deaf {
                        let pos = if spatial { positions.get(id).copied().unwrap_or(NO_POSITION) } else { NO_POSITION };
                        p.space.render(pos, p.volume, &self.one, &mut self.l, &mut self.r);
                    }
                }
            }
        }
        // Мой голос: в клип, но не себе в уши.
        if let Ok(mut m) = sh.mine_for_clip.lock() {
            for c in self.clip.iter_mut() {
                match m.pop_front() {
                    Some(s) => *c += s,
                    None => break,
                }
            }
        }
        // Звуки событий себе в уши (даже если звук друзей выключен).
        if let Ok(mut q) = sh.cues.lock() {
            for i in 0..FRAME {
                match q.pop_front() {
                    Some(s) => {
                        self.l[i] += s;
                        self.r[i] += s;
                    }
                    None => break,
                }
            }
        }
        // Саундборд себе в уши.
        if let Ok(mut q) = sh.board_local.lock() {
            let g = f32::from_bits(sh.board_gain.load(Ordering::Relaxed));
            for i in 0..FRAME {
                match q.pop_front() {
                    Some(s) => {
                        self.l[i] += s * g;
                        self.r[i] += s * g;
                    }
                    None => break,
                }
            }
        }
        if let Ok(mut t) = sh.test.lock() {
            if let MicTest::Playing(q) = &mut *t {
                for i in 0..FRAME {
                    match q.pop_front() {
                        Some(s) => {
                            self.l[i] += s;
                            self.r[i] += s;
                        }
                        None => break,
                    }
                }
                if q.is_empty() {
                    *t = MicTest::Idle;
                }
            }
        }
        // Клип пишется, только пока я в голосе.
        if sh.in_voice.load(Ordering::Relaxed) {
            if let Ok(mut c) = sh.clip.lock() {
                c.push(&self.clip);
            }
        }
    }
}

/// PCM 48 кГц моно → файл Ogg Opus (играется в любом плеере и в Телеграме).
pub fn encode_ogg_opus(pcm: &[f32]) -> Result<Vec<u8>> {
    use ogg::writing::{PacketWriteEndInfo, PacketWriter};
    const PRE_SKIP: u16 = 312;
    let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Audio)?;
    enc.set_bitrate(opus::Bitrate::Bits(64_000))?;
    let mut out = Vec::new();
    {
        let mut w = PacketWriter::new(&mut out);
        let serial = 0x7475_6d61; // «tuma»
        let mut head = b"OpusHead".to_vec();
        head.push(1);
        head.push(1);
        head.extend(PRE_SKIP.to_le_bytes());
        head.extend(RATE.to_le_bytes());
        head.extend(0i16.to_le_bytes());
        head.push(0);
        w.write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)?;
        let vendor = b"tuman";
        let mut tags = b"OpusTags".to_vec();
        tags.extend((vendor.len() as u32).to_le_bytes());
        tags.extend(vendor);
        tags.extend(0u32.to_le_bytes());
        w.write_packet(tags, serial, PacketWriteEndInfo::EndPage, 0)?;
        let frames: Vec<&[f32]> = pcm.chunks(FRAME).collect();
        let mut buf = [0u8; 4000];
        let mut padded = [0f32; FRAME];
        for (i, f) in frames.iter().enumerate() {
            padded.fill(0.0);
            padded[..f.len()].copy_from_slice(f);
            let n = enc.encode_float(&padded, &mut buf)?;
            let gp = PRE_SKIP as u64 + ((i + 1) * FRAME) as u64;
            let end = if i + 1 == frames.len() {
                PacketWriteEndInfo::EndStream
            } else if (i + 1) % 50 == 0 {
                PacketWriteEndInfo::EndPage
            } else {
                PacketWriteEndInfo::NormalPacket
            };
            w.write_packet(buf[..n].to_vec(), serial, end, gp)?;
        }
    }
    Ok(out)
}

/// Звук для саундборда: mp3/wav/ogg → 48 кГц моно, не длиннее 5 секунд.
pub fn decode_sound(bytes: Vec<u8>, ext: &str) -> Result<Vec<f32>> {
    use symphonia::core::{
        codecs::audio::AudioDecoderOptions,
        formats::{probe::Hint, FormatOptions, TrackType},
        io::MediaSourceStream,
        meta::MetadataOptions,
    };
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| anyhow!("не получилось прочитать звук: подходят mp3, wav и ogg"))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| anyhow!("в файле нет звука"))?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| anyhow!("в файле нет звука"))?.clone();
    let track_id = track.id;
    let rate = params.sample_rate.unwrap_or(RATE);
    let channels = params.channels.as_ref().map(|c| c.count()).unwrap_or(1).max(1);
    let mut dec = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|_| anyhow!("этот формат звука не поддерживается"))?;
    let mut mono = Vec::new();
    let mut inter: Vec<f32> = Vec::new();
    let limit = rate as usize * 5 + rate as usize / 2;
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id != track_id {
            continue;
        }
        let Ok(buf) = dec.decode(&packet) else { continue };
        inter.resize(buf.samples_interleaved(), 0.0);
        buf.copy_to_slice_interleaved(&mut inter);
        for f in inter.chunks(channels) {
            mono.push(f.iter().sum::<f32>() / channels as f32);
        }
        if mono.len() > limit {
            return Err(anyhow!("звук длиннее 5 секунд, обрежь его"));
        }
    }
    if mono.is_empty() {
        return Err(anyhow!("в файле нет звука"));
    }
    let mut out = Vec::with_capacity(mono.len() * RATE as usize / rate as usize + 8);
    Resampler::new(rate, RATE).process(&mono, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_frames(n: u32) -> Vec<Bytes> {
        let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut out = [0u8; 1500];
        (0..n)
            .map(|i| {
                let pcm: Vec<f32> = (0..FRAME)
                    .map(|k| ((i as usize * FRAME + k) as f32 * 0.0576).sin() * 0.3)
                    .collect();
                let len = enc.encode_float(&pcm, &mut out).unwrap();
                Bytes::copy_from_slice(&out[..len])
            })
            .collect()
    }

    #[test]
    fn jitter_waits_reorders_and_conceals_loss() {
        let frames = encode_frames(10);
        let mut p = PeerAudio::new().unwrap();
        let mut out = [0f32; FRAME];
        let mode = Latency::Stable; // запас 6 кадров: видно ожидание и перестановку

        // Пока не накопилось 6 кадров, молчим.
        for i in [0, 1, 2] {
            p.push(i, frames[i as usize].clone());
        }
        assert!(!p.pull(&mut out, mode));

        // Пакеты пришли не по порядку, пакет 5 потерялся.
        for i in [7, 3, 4, 6] {
            p.push(i, frames[i as usize].clone());
        }
        let played = (0..8).filter(|_| p.pull(&mut out, mode)).count();
        // 0,1,2,3,4, потом 5 «дорисован», 6, 7 = восемь кадров подряд без дыр.
        assert_eq!(played, 8);
        let energy: f32 = out.iter().map(|x| x * x).sum();
        assert!(energy > 0.5, "после декодирования должен быть звук");

        // Запоздавший пакет 5 уже не нужен.
        p.push(5, frames[5].clone());
        assert!(!p.pull(&mut out, mode), "старое не играем, ждём новую порцию");
    }

    #[test]
    fn understands_old_20ms_packets() {
        let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut buf = [0u8; 1500];
        let mut p = PeerAudio::new().unwrap();
        for i in 0..4u32 {
            let pcm: Vec<f32> = (0..960).map(|k| ((i as usize * 960 + k) as f32 * 0.05).sin() * 0.3).collect();
            let n = enc.encode_float(&pcm, &mut buf).unwrap();
            p.push(i, Bytes::copy_from_slice(&buf[..n]));
        }
        let mut out = [0f32; FRAME];
        let played = (0..8).filter(|_| p.pull(&mut out, Latency::Min)).count();
        assert_eq!(played, 8, "4 куска по 20 мс = 8 кусков по 10 мс");
    }

    #[test]
    fn agc_lifts_quiet_voice() {
        let sh = shared();
        sh.ptt.store(true, Ordering::Relaxed);
        sh.noise.store(Noise::Off as u8, Ordering::Relaxed);
        let mut chain = MicChain::new().unwrap();
        let mut last = 0f32;
        for f in 0..200 {
            let mut frame: Vec<f32> = (0..FRAME).map(|k| ((f * FRAME + k) as f32 * 0.06).sin() * 0.02).collect();
            chain.process(&sh, &mut frame);
            last = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
        }
        println!("тихий голос 0.014 → после автогромкости {last:.3}");
        assert!(last > 0.04, "тихий голос стал громче");
        assert!(f32::from_bits(sh.mic_level.load(Ordering::Relaxed)) > 0.1, "индикатор видит голос");
    }

    #[test]
    fn min_latency_starts_with_one_frame_and_adapts() {
        let frames = encode_frames(40);
        let mut p = PeerAudio::new().unwrap();
        let mut out = [0f32; FRAME];
        // Ровная сеть: в режиме «Минимальная» играем, как только пришёл первый пакет (10 мс).
        p.push(0, frames[0].clone());
        assert!(p.pull(&mut out, Latency::Min));
        assert_eq!(p.buffer_ms(), 10);

        // Сеть задёргалась: запас сам растёт, но не выше 150 мс.
        p.jitter_ms = 25.0;
        p.update_target(Latency::Min);
        assert!(p.target > 1 && p.target <= JITTER_CAP, "запас вырос до {}", p.target);
        p.jitter_ms = 500.0;
        p.update_target(Latency::Min);
        assert_eq!(p.target, JITTER_CAP);

        // Сеть выплюнула пачку: лишнее выкидываем, задержка не копится.
        p.jitter_ms = 0.0;
        for i in 1..20 {
            p.push(i, frames[i as usize].clone());
        }
        p.pull(&mut out, Latency::Min);
        assert!(p.jitter.len() <= 2, "осталось {} кадров запаса", p.jitter.len());
    }

    fn shared() -> Arc<Shared> {
        let a = Audio::new();
        a.shared.clone()
    }

    /// Гул вентилятора или кулера: шум без высоких частот.
    fn white_noise(seed: &mut u32, out: &mut [f32]) {
        let mut lp = 0f32;
        for s in out.iter_mut() {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let w = (*seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
            lp = lp * 0.97 + w * 0.03;
            *s = lp * 2.0;
        }
    }

    #[test]
    fn mic_ptt_mute_and_voice_gate() {
        let sh = shared();
        let mut chain = MicChain::new().unwrap();
        let mut seed = 1;
        let mut frame = [0f32; FRAME];
        let mut count = |sh: &Shared, chain: &mut MicChain, n: usize| {
            (0..n)
                .filter(|_| {
                    white_noise(&mut seed, &mut frame);
                    chain.process(sh, &mut frame).is_some()
                })
                .count()
        };
        // PTT не зажат: тишина, процессор не тратится.
        assert_eq!(count(&sh, &mut chain, 20), 0);
        // Зажат: каждый кадр уходит.
        sh.ptt.store(true, Ordering::Relaxed);
        assert_eq!(count(&sh, &mut chain, 20), 20);
        // Микрофон выключен: ничего, даже с зажатым V.
        sh.muted.store(true, Ordering::Relaxed);
        assert_eq!(count(&sh, &mut chain, 20), 0);
        sh.muted.store(false, Ordering::Relaxed);
        sh.ptt.store(false, Ordering::Relaxed);
        // «По голосу» с сильным шумодавом: ровный шум вентилятора голосом не считается.
        sh.open_mic.store(true, Ordering::Relaxed);
        sh.noise.store(Noise::High as u8, Ordering::Relaxed);
        let sent = count(&sh, &mut chain, 100);
        assert!(sent < 10, "шум не должен включать микрофон, ушло {sent} кадров из 100");
    }

    #[test]
    fn denoise_reduces_noise_energy() {
        let sh = shared();
        sh.ptt.store(true, Ordering::Relaxed);
        let energy = |level: Noise| {
            sh.noise.store(level as u8, Ordering::Relaxed);
            let mut chain = MicChain::new().unwrap();
            let mut seed = 7;
            let mut frame = [0f32; FRAME];
            let mut e = 0.0;
            for i in 0..100 {
                white_noise(&mut seed, &mut frame);
                chain.process(&sh, &mut frame);
                if i >= 50 {
                    e += frame.iter().map(|x| x * x).sum::<f32>();
                }
            }
            e
        };
        let off = energy(Noise::Off);
        let high = energy(Noise::High);
        println!("шум без шумодава {off:.2}, с сильным {high:.2}");
        assert!(high < off * 0.1, "сильный шумодав должен убрать гул минимум в 10 раз");
    }

    #[test]
    fn mic_test_records_then_plays() {
        let sh = shared();
        let a = Audio { shared: sh.clone(), cmd: Mutex::new(mpsc::channel().0) };
        let mut chain = MicChain::new().unwrap();
        a.start_mic_test();
        assert_eq!(a.mic_test_state(), "recording");
        let mut frame = [0.1f32; FRAME];
        for _ in 0..(TEST_SAMPLES / FRAME) {
            assert!(chain.process(&sh, &mut frame).is_none(), "во время проверки друзьям ничего не уходит");
        }
        assert_eq!(a.mic_test_state(), "playing");
    }

    #[test]
    fn spatial_left_right_back() {
        let tone: Vec<f32> = (0..FRAME).map(|i| (i as f32 * 0.05).sin()).collect();
        let energy = |pos: u8| {
            let mut sp = Spatial::default();
            let (mut l, mut r) = ([0f32; FRAME], [0f32; FRAME]);
            sp.render(pos, 1.0, &tone, &mut l, &mut r);
            (l.iter().map(|x| x * x).sum::<f32>(), r.iter().map(|x| x * x).sum::<f32>())
        };
        let (l, r) = energy(2);
        assert!(r > l * 10.0, "справа: в правом ухе громче");
        let (l, r) = energy(6);
        assert!(l > r * 10.0, "слева: в левом ухе громче");
        let (lf, rf) = energy(0);
        let (lb, rb) = energy(4);
        assert!((lf - rf).abs() < 1.0, "спереди: поровну");
        assert!(lb + rb < lf + rf, "сзади: чуть приглушено");
        let (l, r) = energy(NO_POSITION);
        assert!((l - r).abs() < 1e-3);
    }

    #[test]
    fn clip_ring_and_ogg() {
        let mut ring = ClipRing { buf: VecDeque::new(), cap: RATE as usize };
        for _ in 0..100 {
            ring.push(&[0.5; FRAME]);
        }
        assert_eq!(ring.buf.len(), RATE as usize, "держит только последние N секунд");
        let pcm: Vec<f32> = (0..RATE as usize * 2).map(|i| (i as f32 * 0.03).sin() * 0.3).collect();
        let ogg = encode_ogg_opus(&pcm).unwrap();
        assert_eq!(&ogg[..4], b"OggS");
        assert!(ogg.windows(8).any(|w| w == b"OpusHead"));
        println!("2 сек клипа = {} КБ", ogg.len() / 1024);
    }

    #[test]
    fn board_goes_out_even_without_ptt() {
        let sh = shared();
        let a = Audio { shared: sh.clone(), cmd: Mutex::new(mpsc::channel().0) };
        let mut chain = MicChain::new().unwrap();
        let mut frame = [0f32; FRAME];
        assert!(chain.process(&sh, &mut frame).is_none());
        a.play_board(&vec![0.3; FRAME * 3]);
        let sent = (0..5).filter(|_| { frame.fill(0.0); chain.process(&sh, &mut frame).is_some() }).count();
        assert_eq!(sent, 3, "три кадра звука ушли друзьям без нажатия V");
        sh.muted.store(true, Ordering::Relaxed);
        a.play_board(&vec![0.3; FRAME * 3]);
        assert!(chain.process(&sh, &mut frame).is_none(), "микрофон выключен: и звуки не уходят");
    }

    /// Замер задержки всей цепочки без сети: щелчок на входе → когда он слышен на выходе.
    #[test]
    fn pipeline_delay() {
        for (mode, noise) in [(Latency::Min, Noise::Mid), (Latency::Min, Noise::Off), (Latency::Normal, Noise::Mid)] {
            let sh = shared();
            sh.ptt.store(true, Ordering::Relaxed);
            sh.noise.store(noise as u8, Ordering::Relaxed);
            sh.latency.store(mode as u8, Ordering::Relaxed);
            let mut chain = MicChain::new().unwrap();
            let mut peer = PeerAudio::new().unwrap();
            let mut out = [0f32; FRAME];
            let mut heard_at = None;
            let click_at = 20 * FRAME + 100; // щелчок на 200-й мс
            // Тон вместо щелчка: шумодав пропускает голосоподобный звук, а не одиночный импульс.
            let input = |i: usize| if i >= click_at && i < click_at + 4800 { ((i - click_at) as f32 * 0.06).sin() * 0.5 } else { 0.0 };
            for f in 0..100 {
                let mut frame: Vec<f32> = (0..FRAME).map(|k| input(f * FRAME + k)).collect();
                if let Some(pkt) = chain.process(&sh, &mut frame) {
                    let seq = u32::from_be_bytes([pkt[0], pkt[1], pkt[2], pkt[3]]);
                    peer.push(seq, pkt.slice(4..));
                }
                // Кадр уходит в сеть сразу и сразу же приходит (сеть = 0 мс).
                if peer.pull(&mut out, mode) && heard_at.is_none() {
                    if let Some(k) = out.iter().position(|x| x.abs() > 0.1) {
                        heard_at = Some(f * FRAME + k);
                    }
                }
            }
            let heard = heard_at.expect("звук должен дойти");
            // Плюс кусок, который копится до отправки: звук в начале куска ждёт его конца.
            let ms = (heard - click_at) as f32 / 48.0 + FRAME_MS as f32;
            println!("режим {mode:?}, шумодав {noise:?}: {ms:.1} мс от входа до выхода (без сети и звуковых карт)");
            if mode == Latency::Min {
                assert!(ms < 40.0, "{ms}");
            }
        }
    }

    #[test]
    fn resampler_keeps_length_ratio() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        r.process(&vec![0.5; 44_100], &mut out);
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
    }
}
