//! Звук: микрофон → Opus → сеть, сеть → буфер против рывков → Opus → микшер → наушники.
//!
//! Внутри всё в 48 кГц моно. Если устройство работает на другой частоте или в стерео,
//! звук переводится на входе и на выходе.
//!
//! cpal-потоки на Windows нельзя передавать между потоками, поэтому ими владеет
//! отдельный поток `tuman-audio`, а команды ему идут через канал.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        atomic::{AtomicBool, Ordering},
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
    peers: Mutex<HashMap<[u8; 32], PeerAudio>>,
    sink: OnceLock<VoiceSink>,
}

impl Shared {
    fn wants_transmit(&self) -> bool {
        !self.muted.load(Ordering::Relaxed)
            && !self.deafened.load(Ordering::Relaxed)
            && (self.open_mic.load(Ordering::Relaxed) || self.ptt.load(Ordering::Relaxed))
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
    pub fn is_transmitting(&self) -> bool {
        self.shared.transmitting.load(Ordering::Relaxed)
    }

    pub fn add_peer(&self, id: [u8; 32]) {
        if let Ok(p) = PeerAudio::new() {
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
    let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip)?;
    enc.set_bitrate(opus::Bitrate::Bits(32_000))?;
    enc.set_inband_fec(true)?;
    enc.set_packet_loss_perc(5)?;
    let mut seq: u32 = 0;
    let mut packet = [0u8; 1500];

    let stream = dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _| {
            let tx = shared.wants_transmit();
            shared.transmitting.store(tx, Ordering::Relaxed);
            if !tx {
                pcm.clear();
                return;
            }
            mono.clear();
            for frame in data.chunks(ch) {
                let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                mono.push(sum / ch as f32);
            }
            resampler.process(&mono, &mut pcm);
            let Some(sink) = shared.sink.get() else { return };
            while pcm.len() >= FRAME {
                packet[..4].copy_from_slice(&seq.to_be_bytes());
                if let Ok(n) = enc.encode_float(&pcm[..FRAME], &mut packet[4..]) {
                    sink(Bytes::copy_from_slice(&packet[..4 + n]));
                    seq = seq.wrapping_add(1);
                }
                pcm.drain(..FRAME);
            }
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

    #[test]
    fn resampler_keeps_length_ratio() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        r.process(&vec![0.5; 44_100], &mut out);
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
    }
}
