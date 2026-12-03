//! Два «компа» в одном процессе: подключение по коду, сообщение, голосовые пакеты.
//! Запуск: cargo test --test two_peers -- --nocapture

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::Bytes;
use tuman_lib::{
    audio::{Audio, FRAME, RATE},
    net::{EventSink, Net},
};

type Log = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

fn sink() -> (EventSink, Log) {
    let log: Log = Arc::default();
    let l = log.clone();
    (Arc::new(move |name, v| l.lock().unwrap().push((name.to_string(), v))), log)
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("tuman-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

async fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(secs), "не дождались: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("ok: {what} за {} мс", start.elapsed().as_millis());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_peers_talk() {
    let (ev_a, log_a) = sink();
    let (ev_b, _log_b) = sink();
    let audio_a = Audio::new();
    let audio_b = Audio::new();
    let a = Net::start(ev_a, temp_dir("a"), "Валера".into(), audio_a.clone()).await.unwrap();
    let b = Net::start(ev_b, temp_dir("b"), "Жека".into(), audio_b.clone()).await.unwrap();

    let ticket = a.ticket().await.unwrap();
    println!("код: {}...", &ticket[..40]);
    assert!(b.connect(&a.id()).await.is_err(), "мусор вместо кода должен отклоняться");
    b.connect(&ticket).await.expect("подключение по коду");
    wait_for("оба видят друг друга", 10, || a.peer_count() == 1 && b.peer_count() == 1).await;

    // Сообщение от Жеки доходит до Валеры с правильным ником.
    b.send_chat("привет из теста".into());
    wait_for("сообщение дошло", 5, || {
        log_a.lock().unwrap().iter().any(|(n, v)| {
            n == "chat" && v["text"] == "привет из теста" && v["nick"] == "Жека"
        })
    })
    .await;

    // Голос: 50 кадров синуса по 20 мс, как их шлёт микрофон.
    let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
    let mut out = [0u8; 1500];
    let mut phase = 0f32;
    let b_id: [u8; 32] = data_encoding::HEXLOWER.decode(b.id().as_bytes()).unwrap().try_into().unwrap();
    for seq in 0u32..50 {
        let pcm: Vec<f32> = (0..FRAME)
            .map(|_| {
                phase += 2.0 * std::f32::consts::PI * 440.0 / RATE as f32;
                phase.sin() * 0.3
            })
            .collect();
        let n = enc.encode_float(&pcm, &mut out).unwrap();
        let mut pkt = seq.to_be_bytes().to_vec();
        pkt.extend_from_slice(&out[..n]);
        b.broadcast_voice(Bytes::from(pkt));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    wait_for("голос дошёл, Валера видит, что Жека говорит", 3, || audio_a.is_speaking(&b_id)).await;
    let got = audio_a.debug_buffered(&b_id);
    println!("в буфере у Валеры {got} пакетов из 50");
    assert!(got >= 40, "дошло слишком мало голосовых пакетов: {got}");
}
