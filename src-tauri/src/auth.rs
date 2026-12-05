//! Доступ (SPEC 3.1).
//!
//! - Ключ админа один на всю компанию. Его открытая часть вшита в программу (`admin_pub.rs`),
//!   поэтому подделать админа нельзя. Закрытая часть лежит только на компах админа (`admin.key`).
//! - На второй комп админа ключ переносится «кодом администратора»: ключ, зашифрованный паролем.
//! - Пропуск участника: `{node, nick, issued_at, admin}`, подписанный ключом админа.
//!   Хранится у всех, поэтому заходить заново не надо.
//! - Отзыв доступа: тоже подписан админом и тоже хранится у всех. Отзыв сильнее пропуска.
//! - Код приглашения: адрес компа админа + одноразовый токен на 24 часа.

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use iroh::{PublicKey, SecretKey, Signature};
use serde::{Deserialize, Serialize};

const CERT_CTX: &[u8] = b"tuman/cert/v1\0";
const REVOKE_CTX: &[u8] = b"tuman/revoke/v1\0";
const CONFIG_CTX: &[u8] = b"tuman/config/v1\0";
const PRANK_CTX: &[u8] = b"tuman/prank/v1\0";
pub const INVITE_PREFIX: &str = "TUMAN-";
const ADMIN_CODE_PREFIX: &str = "TUMAN-ADMIN-";
pub const INVITE_TTL_MS: u64 = 24 * 60 * 60 * 1000;

fn b32() -> data_encoding::Encoding {
    data_encoding::BASE32_NOPAD
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("нет источника случайных чисел");
    b
}

// ---------- Ники ----------

/// Ключ для сравнения ников: «Жека», «жека», «Жeка» (латинская e), «Ж е к а» и «Жёка»/«Жека»
/// считаются одним ником, чтобы нельзя было притвориться другим.
pub fn nick_key(nick: &str) -> String {
    nick.chars()
        .flat_map(|c| c.to_lowercase())
        .filter(|c| c.is_alphanumeric())
        .map(|c| match c {
            'ё' => 'е',
            'a' => 'а',
            'b' => 'в',
            'c' => 'с',
            'e' => 'е',
            'h' => 'н',
            'k' => 'к',
            'm' => 'м',
            'o' => 'о',
            'p' => 'р',
            't' => 'т',
            'x' => 'х',
            'y' => 'у',
            '0' => 'о',
            '3' => 'з',
            other => other,
        })
        .collect()
}

// ---------- Пропуска и отзывы ----------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Cert {
    pub node: PublicKey,
    pub nick: String,
    pub issued_at: u64,
    pub admin: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SignedCert {
    pub cert: Cert,
    pub sig: Signature,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Revocation {
    pub node: PublicKey,
    pub at: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SignedRevocation {
    pub rev: Revocation,
    pub sig: Signature,
}

fn signing_bytes(ctx: &[u8], v: &impl Serialize) -> Vec<u8> {
    let mut b = ctx.to_vec();
    b.extend(serde_json::to_vec(v).expect("сериализация"));
    b
}

impl SignedCert {
    pub fn issue(admin: &SecretKey, cert: Cert) -> Self {
        let sig = admin.sign(&signing_bytes(CERT_CTX, &cert));
        Self { cert, sig }
    }
    pub fn verify(&self, admin_pub: &PublicKey) -> bool {
        admin_pub.verify(&signing_bytes(CERT_CTX, &self.cert), &self.sig).is_ok()
    }
}

impl SignedRevocation {
    pub fn issue(admin: &SecretKey, rev: Revocation) -> Self {
        let sig = admin.sign(&signing_bytes(REVOKE_CTX, &rev));
        Self { rev, sig }
    }
    pub fn verify(&self, admin_pub: &PublicKey) -> bool {
        admin_pub.verify(&signing_bytes(REVOKE_CTX, &self.rev), &self.sig).is_ok()
    }
}

/// Общая настройка от админа (сейчас: ключ FACEIT). Подписана, новее заменяет старое.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Config {
    pub faceit_key: String,
    pub ts: u64,
    /// Ключ Tenor для гифок. Пустой не пишется: так старые подписи остаются верными.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gif_key: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SignedConfig {
    pub config: Config,
    pub sig: Signature,
}

impl SignedConfig {
    pub fn issue(admin: &SecretKey, config: Config) -> Self {
        let sig = admin.sign(&signing_bytes(CONFIG_CTX, &config));
        Self { config, sig }
    }
    pub fn verify(&self, admin_pub: &PublicKey) -> bool {
        self.config.faceit_key.len() <= 100 && self.config.gif_key.len() <= 100 && admin_pub.verify(&signing_bytes(CONFIG_CTX, &self.config), &self.sig).is_ok()
    }
}

// ---------- Прикол для друга ----------

/// Файл прикола: картинка, гифка, видео или звук (по хешу, лежит в blobs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FileRef {
    pub hash: String,
    pub mime: String,
    pub size: u64,
}

/// Прикол для одного друга: свои обои и скример на кнопке GIF.
/// Подписан админом: сам друг его не уберёт и никто не подделает.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Prank {
    pub target: PublicKey,
    pub active: bool,
    pub wallpaper: Option<FileRef>,
    pub screamer: Option<FileRef>,
    pub sound: Option<FileRef>,
    /// Убрать всё само после первого срабатывания
    pub auto_remove: bool,
    pub ts: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SignedPrank {
    pub prank: Prank,
    pub sig: Signature,
}

impl SignedPrank {
    pub fn issue(admin: &SecretKey, prank: Prank) -> Self {
        let sig = admin.sign(&signing_bytes(PRANK_CTX, &prank));
        Self { prank, sig }
    }
    pub fn verify(&self, admin_pub: &PublicKey) -> bool {
        let files = [&self.prank.wallpaper, &self.prank.screamer, &self.prank.sound];
        files.iter().all(|f| f.as_ref().is_none_or(|f| f.hash.len() == 64 && f.mime.len() <= 80))
            && admin_pub.verify(&signing_bytes(PRANK_CTX, &self.prank), &self.sig).is_ok()
    }
    pub fn hashes(&self) -> Vec<String> {
        [&self.prank.wallpaper, &self.prank.screamer, &self.prank.sound].iter().filter_map(|f| f.as_ref().map(|f| f.hash.clone())).collect()
    }
}

/// Список участников: у каждого своя копия, при встрече копии сливаются.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Roster {
    pub certs: Vec<SignedCert>,
    pub revoked: Vec<SignedRevocation>,
    #[serde(default)]
    pub config: Option<SignedConfig>,
}

impl Roster {
    /// Загрузить с диска. Всё, что не подписано админом, выкидывается.
    pub fn load(dir: &Path, admin_pub: &PublicKey) -> Self {
        let raw: Roster = std::fs::read(dir.join("roster.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut r = Roster::default();
        r.merge(raw, admin_pub);
        r
    }
    pub fn save(&self, dir: &Path) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(dir.join("roster.json"), b);
        }
    }

    pub fn is_revoked(&self, node: &PublicKey) -> bool {
        self.revoked.iter().any(|r| &r.rev.node == node)
    }

    /// Действующий пропуск этого компа, если он есть и не отозван.
    pub fn cert_of(&self, node: &PublicKey) -> Option<&SignedCert> {
        if self.is_revoked(node) {
            return None;
        }
        self.certs.iter().find(|c| &c.cert.node == node)
    }

    /// Если ник уже занят другим участником, вернёт его ник.
    pub fn nick_taken(&self, nick: &str, except: &PublicKey) -> Option<String> {
        let key = nick_key(nick);
        self.members()
            .into_iter()
            .find(|c| &c.node != except && nick_key(&c.nick) == key)
            .map(|c| c.nick.clone())
    }

    pub fn members(&self) -> Vec<&Cert> {
        self.certs.iter().map(|c| &c.cert).filter(|c| !self.is_revoked(&c.node)).collect()
    }

    /// Добавить проверенный пропуск. Новее заменяет старый (например, сменился ник).
    pub fn add_cert(&mut self, c: SignedCert, admin_pub: &PublicKey) -> bool {
        if !c.verify(admin_pub) {
            return false;
        }
        match self.certs.iter_mut().find(|x| x.cert.node == c.cert.node) {
            Some(old) if old.cert.issued_at >= c.cert.issued_at => false,
            Some(old) => {
                *old = c;
                true
            }
            None => {
                self.certs.push(c);
                true
            }
        }
    }

    pub fn add_revocation(&mut self, r: SignedRevocation, admin_pub: &PublicKey) -> bool {
        if !r.verify(admin_pub) || self.is_revoked(&r.rev.node) {
            return false;
        }
        self.revoked.push(r);
        true
    }

    pub fn set_config(&mut self, c: SignedConfig, admin_pub: &PublicKey) -> bool {
        if !c.verify(admin_pub) {
            return false;
        }
        if self.config.as_ref().is_some_and(|old| old.config.ts >= c.config.ts) {
            return false;
        }
        self.config = Some(c);
        true
    }

    /// Слить чужую копию. Возвращает true, если что-то изменилось.
    pub fn merge(&mut self, other: Roster, admin_pub: &PublicKey) -> bool {
        let mut changed = false;
        if let Some(c) = other.config {
            changed |= self.set_config(c, admin_pub);
        }
        for r in other.revoked {
            changed |= self.add_revocation(r, admin_pub);
        }
        for c in other.certs {
            changed |= self.add_cert(c, admin_pub);
        }
        changed
    }
}

/// Компы, к которым стоит подключиться, даже если их нет в списке участников
/// (например, комп, с которого выдан код администратора).
pub fn load_contacts(dir: &Path) -> Vec<PublicKey> {
    std::fs::read(dir.join("contacts.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
pub fn save_contacts(dir: &Path, c: &[PublicKey]) {
    if let Ok(b) = serde_json::to_vec(c) {
        let _ = std::fs::write(dir.join("contacts.json"), b);
    }
}

// ---------- Ключ админа ----------

pub fn load_admin_key(dir: &Path, admin_pub: &PublicKey) -> Option<SecretKey> {
    let bytes = std::fs::read(dir.join("admin.key")).ok()?;
    let arr: [u8; 32] = bytes.as_slice().try_into().ok()?;
    let key = SecretKey::from_bytes(&arr);
    (key.public() == *admin_pub).then_some(key)
}

pub fn save_admin_key(dir: &Path, key: &SecretKey) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("admin.key");
    std::fs::write(&path, key.to_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn password_key(password: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0u8; 32];
    argon2::Argon2::default()
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|e| anyhow!("пароль: {e}"))?;
    Ok(out)
}

/// Код администратора: ключ админа и адрес компа, где его выдали, зашифрованные паролем.
/// По адресу второй комп админа находит остальных и получает от него список участников.
pub fn export_admin_code(key: &SecretKey, from_device: &PublicKey, password: &str) -> Result<String> {
    use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit, Nonce};
    if password.chars().count() < 6 {
        bail!("пароль должен быть не короче 6 символов");
    }
    let salt: [u8; 16] = random();
    let nonce: [u8; 12] = random();
    let cipher = ChaCha20Poly1305::new_from_slice(&password_key(password, &salt)?).expect("длина ключа");
    let mut plain = key.to_bytes().to_vec();
    plain.extend_from_slice(from_device.as_bytes());
    let ct = cipher
        .encrypt(&Nonce::from(nonce), plain.as_slice())
        .map_err(|_| anyhow!("не удалось зашифровать"))?;
    let mut raw = salt.to_vec();
    raw.extend_from_slice(&nonce);
    raw.extend(ct);
    Ok(format!("{ADMIN_CODE_PREFIX}{}", b32().encode(&raw)))
}

pub fn import_admin_code(code: &str, password: &str, admin_pub: &PublicKey) -> Result<(SecretKey, PublicKey)> {
    use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit, Nonce};
    let raw = code
        .trim()
        .strip_prefix(ADMIN_CODE_PREFIX)
        .ok_or_else(|| anyhow!("это не код администратора"))?;
    let raw = b32()
        .decode(raw.replace(['-', ' ', '\n'], "").to_uppercase().as_bytes())
        .map_err(|_| anyhow!("код повреждён, скопируй его целиком"))?;
    if raw.len() != 16 + 12 + 64 + 16 {
        bail!("код повреждён, скопируй его целиком");
    }
    let (salt, rest) = raw.split_at(16);
    let (nonce, ct) = rest.split_at(12);
    let nonce: [u8; 12] = nonce.try_into().expect("длина");
    let cipher = ChaCha20Poly1305::new_from_slice(&password_key(password, salt)?).expect("длина ключа");
    let plain = cipher
        .decrypt(&Nonce::from(nonce), ct)
        .map_err(|_| anyhow!("неверный пароль"))?;
    if plain.len() != 64 {
        bail!("код повреждён");
    }
    let key = SecretKey::from_bytes(&plain[..32].try_into().unwrap());
    if key.public() != *admin_pub {
        bail!("это код администратора от другой сборки Тумана");
    }
    let from = PublicKey::from_bytes(&plain[32..].try_into().unwrap()).map_err(|_| anyhow!("код повреждён"))?;
    Ok((key, from))
}

// ---------- Коды приглашения ----------

#[derive(Serialize, Deserialize, Clone)]
pub struct Invite {
    pub token: [u8; 6],
    pub expires: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Invites {
    pub list: Vec<Invite>,
}

impl Invites {
    pub fn load(dir: &Path) -> Self {
        std::fs::read(dir.join("invites.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, dir: &Path) {
        if let Ok(b) = serde_json::to_vec(self) {
            let _ = std::fs::write(dir.join("invites.json"), b);
        }
    }
    pub fn create(&mut self, now: u64) -> [u8; 6] {
        self.list.retain(|i| i.expires > now);
        let token = random();
        self.list.push(Invite { token, expires: now + INVITE_TTL_MS });
        token
    }
    pub fn is_valid(&self, token: &[u8; 6], now: u64) -> bool {
        self.list.iter().any(|i| &i.token == token && i.expires > now)
    }
    /// Одноразовый: после ответа админа код больше не работает.
    pub fn consume(&mut self, token: &[u8; 6]) {
        self.list.retain(|i| &i.token != token);
    }
}

/// `TUMAN-XXXX-XXXX-...`: адрес компа админа (его ключ) и токен.
pub fn encode_invite(admin_device: &PublicKey, token: &[u8; 6]) -> String {
    let mut raw = admin_device.as_bytes().to_vec();
    raw.extend_from_slice(token);
    let s = b32().encode(&raw);
    let groups: Vec<&str> = s.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap()).collect();
    format!("{INVITE_PREFIX}{}", groups.join("-"))
}

pub fn decode_invite(code: &str) -> Result<(PublicKey, [u8; 6])> {
    let code = code.trim();
    if code.starts_with(ADMIN_CODE_PREFIX) {
        bail!("это код администратора, его вводят через «Я администратор»");
    }
    let raw = code
        .strip_prefix(INVITE_PREFIX)
        .ok_or_else(|| anyhow!("код должен начинаться с TUMAN-"))?;
    let raw = b32()
        .decode(raw.replace(['-', ' ', '\n'], "").to_uppercase().as_bytes())
        .map_err(|_| anyhow!("в коде ошибка, скопируй его целиком"))?;
    if raw.len() != 38 {
        bail!("в коде ошибка, скопируй его целиком");
    }
    let id: [u8; 32] = raw[..32].try_into().unwrap();
    let token: [u8; 6] = raw[32..].try_into().unwrap();
    let id = PublicKey::from_bytes(&id).map_err(|_| anyhow!("в коде ошибка"))?;
    Ok((id, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookalike_nicks_collide() {
        for n in ["Жека", "жека", "ЖЕКА", "Жeка", "Ж е к а", "Жека!", "Жёка"] {
            assert_eq!(nick_key(n), nick_key("Жека"), "{n}");
        }
        assert_eq!(nick_key("Tимур"), nick_key("Тимур"));
        assert_ne!(nick_key("Жека"), nick_key("Женя"));
        assert!(nick_key("!!!").is_empty());
    }

    #[test]
    fn certs_revocations_and_codes() {
        let admin = SecretKey::generate();
        let apub = admin.public();
        let friend = SecretKey::generate().public();

        let c = SignedCert::issue(&admin, Cert { node: friend, nick: "Жека".into(), issued_at: 1, admin: false });
        let mut r = Roster::default();
        assert!(r.add_cert(c.clone(), &apub));
        assert!(r.cert_of(&friend).is_some());

        // Подделка: подпись не тем ключом.
        let fake = SignedCert::issue(&SecretKey::generate(), c.cert.clone());
        let mut r2 = Roster::default();
        assert!(!r2.add_cert(fake, &apub));

        // Отзыв сильнее пропуска, даже если пропуск пришёл позже.
        let rev = SignedRevocation::issue(&admin, Revocation { node: friend, at: 2 });
        let mut r3 = Roster::default();
        r3.add_revocation(rev, &apub);
        r3.merge(r.clone(), &apub);
        assert!(r3.cert_of(&friend).is_none());

        // Код приглашения туда и обратно.
        let code = encode_invite(&friend, &[1, 2, 3, 4, 5, 6]);
        assert!(code.starts_with("TUMAN-"));
        assert_eq!(decode_invite(&code.to_lowercase().replace("tuman-", "TUMAN-")).unwrap(), (friend, [1, 2, 3, 4, 5, 6]));

        // Код администратора: верный пароль, неверный пароль.
        let ac = export_admin_code(&admin, &friend, "секрет123").unwrap();
        let (k, from) = import_admin_code(&ac, "секрет123", &apub).unwrap();
        assert_eq!((k.public(), from), (apub, friend));
        assert!(import_admin_code(&ac, "не тот", &apub).is_err());
    }
}
