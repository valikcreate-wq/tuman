//! Полная проверка доступа и связи через настоящий iroh, несколько «компов» в одном процессе.
//! Запуск: cargo test --test two_peers -- --nocapture
//!
//! Сценарий:
//!  1. Валера (админ, Mac) создаёт код приглашения.
//!  2. Жека подаёт заявку; с неверным кодом его не пускает.
//!  3. Валера принимает, Жека получает пропуск и сам подключается.
//!  4. Чат и голос ходят в обе стороны.
//!  5. Использованный код второй раз не работает.
//!  6. Жека перезапускает Туман: заходит сам, без кода.
//!  7. Валера переносит админку на второй комп (ПК) кодом администратора;
//!     неверный пароль не подходит; ПК сам находит Жеку.
//!  8. Чужой комп без пропуска и с поддельным пропуском не пускают.
//!  9. Валера забирает доступ у Жеки: Жека вылетает и больше не заходит.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::Bytes;
use iroh::SecretKey;
use tuman_lib::{
    audio::{Audio, FRAME, RATE},
    auth::{self, Cert, SignedCert},
    chat::GENERAL,
    net::{EventSink, Net},
};

type Log = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

fn sink() -> (EventSink, Log) {
    let log: Log = Arc::default();
    let l = log.clone();
    (Arc::new(move |name, v| l.lock().unwrap().push((name.to_string(), v))), log)
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tuman-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(secs), "не дождались: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("ok: {what} ({} мс)", start.elapsed().as_millis());
}

fn has_event(log: &Log, name: &str, f: impl Fn(&serde_json::Value) -> bool) -> bool {
    log.lock().unwrap().iter().any(|(n, v)| n == name && f(v))
}

fn id_bytes(n: &Net) -> [u8; 32] {
    *n.me().as_bytes()
}

fn send_tone(from: &Net, frames: u32) {
    let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
    let mut out = [0u8; 1500];
    for seq in 0..frames {
        let pcm: Vec<f32> = (0..FRAME).map(|k| ((seq as usize * FRAME + k) as f32 * 0.0576).sin() * 0.3).collect();
        let n = enc.encode_float(&pcm, &mut out).unwrap();
        let mut pkt = seq.to_be_bytes().to_vec();
        pkt.extend_from_slice(&out[..n]);
        from.broadcast_voice(Bytes::from(pkt));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn access_and_voice() {
    let admin = SecretKey::generate();
    let apub = admin.public();

    // 1. Валера: комп с ключом админа.
    let dir_mac = temp_dir("mac");
    let dir_mac_path = dir_mac.clone();
    auth::save_admin_key(&dir_mac, &admin).unwrap();
    let (ev_mac, log_mac) = sink();
    let audio_mac = Audio::new();
    let mac = Net::start(ev_mac, dir_mac, "Валера".into(), audio_mac.clone(), apub).await.unwrap();
    assert!(mac.state().admin && mac.state().member, "админ сам себе выписал пропуск");
    let code = mac.create_invite().unwrap();
    println!("код приглашения: {code}");

    // 2. Жека: новый комп, без пропуска.
    let dir_zheka = temp_dir("zheka");
    let (ev_z, log_z) = sink();
    let audio_z = Audio::new();
    let zheka = Net::start(ev_z, dir_zheka.clone(), String::new(), audio_z.clone(), apub).await.unwrap();
    assert!(!zheka.state().member);
    assert!(zheka.create_invite().is_err(), "не админ не создаёт коды");

    // Код с ошибкой: админ отвечает отказом.
    let (_, good_token) = auth::decode_invite(&code).unwrap();
    let mut bad = good_token;
    bad[0] ^= 1;
    let bad_code = auth::encode_invite(&mac.me(), &bad);
    zheka.join("Жека".into(), &bad_code).await.unwrap();
    wait_for("неверный код отклонён", 15, || zheka.state().join.starts_with("denied")).await;
    assert!(mac.requests().is_empty());

    // Ник админа занят: даже «вaлерa» с латинскими буквами не пройдёт, а код при этом не сгорает.
    zheka.join("вaлерa".into(), &code).await.unwrap();
    wait_for("занятый ник отклонён", 15, || zheka.state().join.contains("уже занят")).await;

    // Верный код: заявка появляется у админа.
    zheka.join("Жека".into(), &code).await.unwrap();
    wait_for("заявка у Валеры", 15, || mac.requests().len() == 1).await;
    wait_for("Жека видит «ждём»", 5, || zheka.state().join == "pending").await;
    let req = mac.requests()[0].clone();
    assert_eq!(req.nick, "Жека");

    // 3. Принять.
    mac.respond(&req.id, true).unwrap();
    wait_for("Жека получил пропуск", 10, || zheka.state().member).await;
    wait_for("Жека и Валера подключились сами", 30, || mac.peer_count() == 1 && zheka.peer_count() == 1).await;
    assert_eq!(zheka.state().nick, "Жека");
    assert!(!zheka.state().admin);
    assert_eq!(mac.members().len(), 2);

    // 4. Чат и голос.
    mac.set_voice(Some(GENERAL.into())).unwrap();
    zheka.set_voice(Some(GENERAL.into())).unwrap();
    zheka.send_chat(GENERAL, "привет".into(), vec![]).unwrap();
    wait_for("сообщение Жеки дошло", 5, || has_event(&log_mac, "chat", |v| v["text"] == "привет" && v["nick"] == "Жека")).await;
    mac.send_chat(GENERAL, "здорово".into(), vec![]).unwrap();
    wait_for("ответ Валеры дошёл", 5, || has_event(&log_z, "chat", |v| v["text"] == "здорово" && v["nick"] == "Валера")).await;
    send_tone(&zheka, 30);
    wait_for("голос Жеки у Валеры", 5, || audio_mac.debug_buffered(&id_bytes(&zheka)) >= 25).await;
    send_tone(&mac, 30);
    wait_for("голос Валеры у Жеки", 5, || audio_z.debug_buffered(&id_bytes(&mac)) >= 25).await;

    // Ключ FACEIT вписывает админ, он сам доходит до друзей. Друг подменить его не может.
    mac.set_faceit_key("test-key-123").unwrap();
    wait_for("Жека получил ключ FACEIT от админа", 5, || zheka.faceit_key().as_deref() == Some("test-key-123")).await;
    assert!(zheka.set_faceit_key("мой-ключ").is_err());
    // Ключ гифок тоже от админа, ключ FACEIT при этом не теряется.
    mac.set_gif_key("gif-key-1").unwrap();
    wait_for("Жека получил ключ гифок", 5, || zheka.gif_key().as_deref() == Some("gif-key-1")).await;
    assert_eq!(zheka.faceit_key().as_deref(), Some("test-key-123"));

    // Админ сменил ник: Жека видит новый ник без переподключения.
    assert!(mac.set_nick("ЖЕКА".into()).is_err(), "админ не может взять ник друга");
    mac.set_nick("Валерон".into()).unwrap();
    mac.send_chat(GENERAL, "я сменил ник".into(), vec![]).unwrap();
    wait_for("новый ник админа у Жеки", 5, || has_event(&log_z, "chat", |v| v["nick"] == "Валерон")).await;

    // 5. Тот же код второй раз не работает.
    // Чужой с ником «Жека» по новому коду: отказ сразу, до админа.
    let (ev_x, _) = sink();
    let stranger = Net::start(ev_x, temp_dir("stranger"), String::new(), Audio::new(), apub).await.unwrap();
    stranger.join("Ж е к а".into(), &mac.create_invite().unwrap()).await.unwrap();
    wait_for("чужой под ником Жеки отклонён", 15, || stranger.state().join.contains("уже занят")).await;
    stranger.join("Чужой".into(), &code).await.unwrap();
    wait_for("использованный код отклонён", 15, || stranger.state().join.contains("устарел")).await;

    // 6. Жека перезапускает Туман: тот же ключ и пропуск, заходит сам.
    zheka.shutdown().await;
    drop(zheka);
    // Пока Жеки нет, Валера пишет: сообщение дойдёт, когда Жека вернётся.
    mac.send_chat(GENERAL, "пока тебя не было".into(), vec![]).unwrap();
    let (ev_z2, log_z2) = sink();
    let audio_z2 = Audio::new();
    let zheka = Net::start(ev_z2, dir_zheka.clone(), String::new(), audio_z2, apub).await.unwrap();
    assert!(zheka.state().member, "пропуск сохранился на диске");
    wait_for("после перезапуска Жека снова в голосе без кода", 40, || zheka.peer_count() == 1).await;
    assert!(zheka.messages(GENERAL).iter().any(|m| m.text == "привет"), "история сохранилась на диске");
    wait_for("Жека получил то, что пропустил", 10, || has_event(&log_z2, "chat", |v| v["text"] == "пока тебя не было")).await;
    assert!(zheka.messages(GENERAL).iter().any(|m| m.text == "пока тебя не было"));

    // 7. Второй комп админа.
    let admin_code = mac.export_admin("пароль-123").unwrap();
    assert!(mac.export_admin("123").is_err(), "короткий пароль не принимается");
    let (ev_pc, log_pc) = sink();
    let audio_pc = Audio::new();
    let pc = Net::start(ev_pc, temp_dir("pc"), String::new(), audio_pc.clone(), apub).await.unwrap();
    assert!(pc.import_admin(&admin_code, "не тот").is_err(), "неверный пароль");
    assert!(!pc.state().admin);
    pc.set_nick("Валера ПК".into()).unwrap();
    pc.import_admin(&admin_code, "пароль-123").unwrap();
    assert!(pc.state().admin && pc.state().member);
    wait_for("ПК нашёл Mac и Жеку сам", 40, || pc.peer_count() == 2 && zheka.peer_count() == 2).await;
    let code2 = pc.create_invite().unwrap();
    assert!(code2.starts_with("TUMAN-"), "ПК тоже создаёт коды");
    wait_for("ПК получил историю общего чата", 10, || pc.messages(GENERAL).iter().any(|m| m.text == "пока тебя не было")).await;

    // Закрытая группа Валеры (Mac и ПК), Жеки там нет.
    let cs = mac.create_group("CS пати", &[pc.id()]).unwrap();
    wait_for("ПК видит новую группу", 10, || pc.groups().iter().any(|g| g.id == cs.id)).await;
    assert!(zheka.groups().iter().all(|g| g.id != cs.id), "Жека чужую группу не видит");
    mac.send_chat(&cs.id, "только для своих".into(), vec![]).unwrap();
    wait_for("сообщение группы дошло до ПК", 10, || has_event(&log_pc, "chat", |v| v["text"] == "только для своих")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!has_event(&log_z2, "chat", |v| v["text"] == "только для своих"), "Жеке не пришло");
    assert!(zheka.send_chat(&cs.id, "пусти".into(), vec![]).is_err(), "Жека не может писать в чужую группу");

    // Файлы: картинка в закрытой группе доходит до своих и не отдаётся чужим.
    let pic: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let sent = pc.send_file(&cs.id, "скрин".into(), "скрин.png", "image/png", &pic).unwrap();
    let hash = sent.attachments[0].hash.clone();
    wait_for("Валера получил сообщение с картинкой", 10, || mac.messages(&cs.id).iter().any(|m| m.attachments.iter().any(|a| a.hash == hash))).await;
    let got = mac.fetch_blob(&hash, &cs.id, Some(pc.me())).await.unwrap();
    assert_eq!(got, pic, "картинка дошла целой");
    assert!(zheka.fetch_blob(&hash, &cs.id, Some(pc.me())).await.is_err(), "Жеке файл из чужой группы не отдают");
    // Файл в «Общем»: Жека скачивает у автора.
    let doc = b"demo file".to_vec();
    let s2 = mac.send_file(GENERAL, String::new(), "readme.txt", "text/plain", &doc).unwrap();
    let h2 = s2.attachments[0].hash.clone();
    wait_for("Жека видит файл в общем", 10, || zheka.messages(GENERAL).iter().any(|m| m.attachments.iter().any(|a| a.hash == h2))).await;
    assert_eq!(zheka.fetch_blob(&h2, GENERAL, Some(mac.me())).await.unwrap(), doc);
    // Гифки только из Tenor.
    assert!(mac.send_gif(GENERAL, "https://evil.example/track.gif", "x").is_err());
    assert!(mac.send_gif(GENERAL, "https://media.tenor.com/abc/x.gif", "кот").is_ok());

    // Призыв «Зайди, заебал»: зовём весь «Общий», Жека отвечает «Да».
    let n = mac.summon(GENERAL).unwrap();
    assert_eq!(n, 2, "позвали Жеку и ПК");
    wait_for("Жеке пришёл призыв", 5, || has_event(&log_z2, "summon", |v| v["nick"] == "Валерон")).await;
    let sid = log_z2.lock().unwrap().iter().find(|(n, _)| n == "summon").unwrap().1["id"].as_str().unwrap().to_string();
    zheka.summon_reply(&mac.id(), &sid, true).unwrap();
    wait_for("Валера получил ответ «да»", 5, || has_event(&log_mac, "summon-reply", |v| v["yes"] == true && v["nick"] == "Жека")).await;
    assert!(zheka.summon(&cs.id).is_err(), "звать можно только в свою группу");

    // «Сообщить о баге»: отчёт Жеки доходит до админа, и только до него.
    let n = zheka.report_bug("не слышно Дамира", "строка журнала".into()).unwrap();
    assert_eq!(n, 2, "ушло на оба компа админа");
    wait_for("отчёт о баге у Валеры", 5, || has_event(&log_mac, "bug-report", |v| v["text"] == "не слышно Дамира" && v["nick"] == "Жека")).await;

    // Голос по каналам: ПК не в голосе, ему голос Валеры не идёт; Жека в «Общем» слышит.
    pc.set_voice(None).unwrap();
    zheka.set_voice(Some(GENERAL.into())).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    send_tone(&mac, 30);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(audio_pc.debug_buffered(&id_bytes(&mac)), 0, "кто не в голосе, тот не слышит");

    // 8. Чужой без пропуска и с поддельным пропуском.
    assert_eq!(stranger.peer_count(), 0);
    let fake_admin = SecretKey::generate();
    let dir_fake = temp_dir("fake");
    // Подделка: пропуск, подписанный не тем ключом, кладём прямо в файл.
    let fake_key = SecretKey::generate();
    std::fs::write(dir_fake.join("device.key"), fake_key.to_bytes()).unwrap();
    let forged = SignedCert::issue(&fake_admin, Cert { node: fake_key.public(), nick: "Хакер".into(), issued_at: 1, admin: true });
    let roster = auth::Roster { certs: vec![forged], revoked: vec![], config: None };
    roster.save(&dir_fake);
    let (ev_f, _) = sink();
    let faker = Net::start(ev_f, dir_fake, "Хакер".into(), Audio::new(), apub).await.unwrap();
    assert!(!faker.state().member, "поддельный пропуск не считается");
    // Даже если подделка сама попробует позвонить, её никто не пустит.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(faker.peer_count(), 0);
    assert!(mac.members().iter().all(|m| m.nick != "Хакер"));

    // Прикол для Жеки: обои + скример на GIF, убирается сам после срабатывания.
    let wall = mac.put_prank_file(b"wallpaper-bytes", "image/jpeg").unwrap();
    let scr = mac.put_prank_file(b"screamer-bytes", "image/jpeg").unwrap();
    assert!(zheka.put_prank_file(b"x", "image/jpeg").is_err(), "друг приколы не делает");
    mac.set_prank(&zheka.id(), Some(wall.clone()), Some(scr.clone()), None, true).unwrap();
    wait_for("прикол дошёл до Жеки вместе с файлами", 10, || zheka.my_prank().is_some()).await;
    assert_eq!(zheka.prank_file(&scr.hash).as_deref(), Some(&b"screamer-bytes"[..]));
    assert!(pc.prank_file(&scr.hash).is_none(), "у ПК прикола нет");
    assert!(std::fs::read_to_string(dir_mac_path.join("pranks.json")).unwrap().contains(&zheka.id()), "прикол сохранён у админа");
    zheka.prank_fired();
    wait_for("Валера узнал, что Жека попался", 5, || has_event(&log_mac, "toast", |v| v.as_str().is_some_and(|t| t.contains("попался")))).await;
    assert!(zheka.my_prank().is_none(), "после срабатывания всё убралось");
    assert!(zheka.prank_file(&scr.hash).is_none(), "файлы скримера удалены");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(zheka.my_prank().is_none(), "снятый прикол не вернулся");

    // 9. Забрать доступ у Жеки.
    let zid = zheka.id();
    mac.revoke(&zid).unwrap();
    wait_for("Жека узнал, что доступа нет", 10, || !zheka.state().member).await;
    wait_for("Жеку отключили у всех", 15, || zheka.peer_count() == 0 && mac.peer_count() == 1 && pc.peer_count() == 1).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(zheka.peer_count(), 0, "после отзыва обратно не заходит");
    assert!(pc.members().iter().all(|m| m.id != zid), "у ПК Жеки тоже нет в списке");
    let _ = log_z2;
}
