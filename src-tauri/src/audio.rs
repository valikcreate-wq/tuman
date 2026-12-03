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
        atomic::{AtomicBool, AtomicU8, Ordering},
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
pub const FRAME: usize = 960;
/// Сколько кадров копим перед началом воспроизведения (60 мс).
const JITTER_TARGET: usize = 3;
/// Если накопилось больше (120 мс), догоняем, выкидывая старое.
const JITTER_MAX: usize = 6;
/// Сколько после последнего пакета человек считается говорящим.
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
const VAD_HANG_FRAMES: u32 = 15;

/// Звук одного друга.
struct PeerAudio {
    jitter: BTreeMap<u32, Bytes>,
    next_seq: Option<u32>,
    buffering: bool,
    decoder: opus::Decoder,
    last_packet: Option<Instant>,
    volume: f32,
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
        })
    }

    fn push(&mut self, seq: u32, payload: Bytes) {
        if let Some(next) = self.next_seq {
            if !self.buffering && seq < next {
                return; // опоздал, уже проиграли это место
            }
        }
        self.jitter.insert(seq, payload);
        self.last_packet = Some(Instant::now());
        // Защита от бесконечного роста, если вывод звука стоит.
        while self.jitter.len() > 50 {
            self.jitter.pop_first();
        }
    }

    /// Достать следующие 20 мс. `false`, если сейчас этому человеку нечего играть.
    fn pull(&mut self, out: &mut [f32; FRAME]) -> bool {
        if self.buffering {
            if self.jitter.len() < JITTER_TARGET {
                return false;
            }
            self.buffering = false;
            self.next_seq = self.jitter.keys().next().copied();
        }
        if self.jitter.len() > JITTER_MAX {
            while self.jitter.len() > JITTER_TARGET {
                self.jitter.pop_first();
            }
            self.next_seq = self.jitter.keys().next().copied();
        }
        let Some(seq) = self.next_seq else {
            self.buffering = true;
            return false;
        };
        let decoded = if let Some(pkt) = self.jitter.remove(&seq) {
            self.decoder.decode_float(&pkt, out, false)
        } else if self.jitter.is_empty() {
            // Человек замолчал или сеть встала: ждём новую порцию.
            self.buffering = true;
            return false;
        } else {
            // Пакет потерялся: Opus сам «дорисует» кусок.
            self.decoder.decode_float(&[], out, false)
        };
        self.next_seq = Some(seq.wrapping_add(1));
        matches!(decoded, Ok(n) if n == FRAME)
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
    noise: AtomicU8,
    test: Mutex<MicTest>,
    volumes: Mutex<HashMap<[u8; 32], f32>>,
    peers: Mutex<HashMap<[u8; 32], PeerAudio>>,
    sink: OnceLock<VoiceSink>,
}

impl Shared {
    fn testing(&self) -> bool {
        matches!(*self.test.lock().unwrap(), MicTest::Recording(_))
    }
}

/// Обработка микрофона по кадрам 20 мс: шумодав → решение «передавать или нет» → Opus.
/// Отдельно от cpal, чтобы проверять тестами без настоящего микрофона.
pub struct MicChain {
    denoise: Box<nnnoiseless::DenoiseState<'static>>,
    enc: opus::Encoder,
    seq: u32,
    hang: u32,
    packet: [u8; 1500],
    half_in: [f32; nnnoiseless::FRAME_SIZE],
    half_out: [f32; nnnoiseless::FRAME_SIZE],
}

impl MicChain {
    pub fn new() -> Result<Self> {
        let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip)?;
        enc.set_bitrate(opus::Bitrate::Bits(32_000))?;
        enc.set_inband_fec(true)?;
        enc.set_packet_loss_perc(5)?;
        Ok(Self {
            denoise: nnnoiseless::DenoiseState::new(),
            enc,
            seq: 0,
            hang: 0,
            packet: [0; 1500],
            half_in: [0.0; nnnoiseless::FRAME_SIZE],
            half_out: [0.0; nnnoiseless::FRAME_SIZE],
        })
    }

    /// Обработать 20 мс. Вернёт голосовой пакет, если сейчас нужно передавать.
    fn process(&mut self, sh: &Shared, frame: &mut [f32]) -> Option<Bytes> {
        let voice_mode = sh.open_mic.load(Ordering::Relaxed);
        let silent = sh.muted.load(Ordering::Relaxed)
            || sh.deafened.load(Ordering::Relaxed)
            || !sh.in_voice.load(Ordering::Relaxed);
        let testing = sh.testing();
        let ptt = sh.ptt.load(Ordering::Relaxed);
        let noise = Noise::from_u8(sh.noise.load(Ordering::Relaxed));

        // Ничего не нужно: не тратим процессор на шумодав.
        if !testing && (silent || (!voice_mode && !ptt)) {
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

        let tx = !silent && gate;
        sh.transmitting.store(tx, Ordering::Relaxed);
        if !tx {
            return None;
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
            noise: AtomicU8::new(2),
            test: Mutex::new(MicTest::Idle),
            volumes: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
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
    /// Не в голосовом канале: микрофон не обрабатывается и никуда не уходит.
    pub fn set_in_voice(&self, on: bool) {
        self.shared.in_voice.store(on, Ordering::Relaxed);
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
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::SetDevices { input: in_name, output: out_name, reply } => {
                // Сначала закрываем старые потоки, потом открываем новые.
                drop(input.take());
                drop(output.take());
                let res = (|| -> Result<()> {
                    output = Some(build_output(&shared, out_name.as_deref())?);
                    input = Some(build_input(&shared, in_name.as_deref())?);
                    Ok(())
                })();
                if let Err(e) = &res {
                    eprintln!("[audio] {e:#}");
                }
                let _ = reply.send(res);
            }
        }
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

fn build_input(shared: &Arc<Shared>, name: Option<&str>) -> Result<Stream> {
    let dev = find_device(true, name)?;
    let sup = dev.default_input_config()?;
    let cfg: StreamConfig = sup.config();
    eprintln!("[audio] микрофон: {dev} ({} Гц, {} кан.)", cfg.sample_rate, cfg.channels);
    match sup.sample_format() {
        SampleFormat::F32 => input_stream::<f32>(&dev, cfg, shared.clone()),
        SampleFormat::I16 => input_stream::<i16>(&dev, cfg, shared.clone()),
        f => Err(anyhow!("микрофон отдаёт неподдерживаемый формат {f:?}")),
    }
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
        |e| eprintln!("[audio] ошибка микрофона: {e}"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

fn build_output(shared: &Arc<Shared>, name: Option<&str>) -> Result<Stream> {
    let dev = find_device(false, name)?;
    let sup = dev.default_output_config()?;
    let cfg: StreamConfig = sup.config();
    eprintln!("[audio] вывод: {dev} ({} Гц, {} кан.)", cfg.sample_rate, cfg.channels);
    match sup.sample_format() {
        SampleFormat::F32 => output_stream::<f32>(&dev, cfg, shared.clone()),
        SampleFormat::I16 => output_stream::<i16>(&dev, cfg, shared.clone()),
        f => Err(anyhow!("устройство вывода ждёт неподдерживаемый формат {f:?}")),
    }
}

fn output_stream<T>(dev: &cpal::Device, cfg: StreamConfig, shared: Arc<Shared>) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let mut resampler = Resampler::new(RATE, cfg.sample_rate);
    let mut ready: Vec<f32> = Vec::with_capacity(8192);
    let mut mix = [0f32; FRAME];
    let mut one = [0f32; FRAME];

    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            let frames = data.len() / ch;
            while ready.len() < frames {
                mix.fill(0.0);
                let deaf = shared.deafened.load(Ordering::Relaxed);
                if let Ok(mut peers) = shared.peers.lock() {
                    for p in peers.values_mut() {
                        if p.pull(&mut one) && !deaf {
                            for (m, s) in mix.iter_mut().zip(one.iter()) {
                                *m += s * p.volume;
                            }
                        }
                    }
                }
                if let Ok(mut t) = shared.test.lock() {
                    if let MicTest::Playing(q) = &mut *t {
                        for m in mix.iter_mut() {
                            match q.pop_front() {
                                Some(s) => *m += s,
                                None => break,
                            }
                        }
                        if q.is_empty() {
                            *t = MicTest::Idle;
                        }
                    }
                }
                resampler.process(&mix, &mut ready);
            }
            for (i, frame) in data.chunks_mut(ch).enumerate() {
                let s = T::from_sample(ready[i].clamp(-1.0, 1.0));
                frame.fill(s);
            }
            ready.drain(..frames);
        },
        |e| eprintln!("[audio] ошибка вывода: {e}"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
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

        // Пока не накопилось 3 кадра, молчим.
        p.push(0, frames[0].clone());
        p.push(1, frames[1].clone());
        assert!(!p.pull(&mut out));

        // Пакеты пришли не по порядку, четвёртый потерялся.
        p.push(5, frames[5].clone());
        p.push(2, frames[2].clone());
        p.push(4, frames[4].clone());
        let mut played = 0;
        for _ in 0..6 {
            if p.pull(&mut out) {
                played += 1;
            }
        }
        // 0,1,2, потом 3 «дорисован», 4, 5 = шесть кадров подряд без дыр.
        assert_eq!(played, 6);
        let energy: f32 = out.iter().map(|x| x * x).sum();
        assert!(energy > 1.0, "после декодирования должен быть звук");

        // Запоздавший пакет 3 уже не нужен.
        p.push(3, frames[3].clone());
        assert!(!p.pull(&mut out), "старое не играем, ждём новую порцию");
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
    fn resampler_keeps_length_ratio() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        r.process(&vec![0.5; 44_100], &mut out);
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
    }
}
