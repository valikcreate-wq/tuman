//! Поиск гифок через Tenor. Запрос идёт из ядра (а не из окна): так ему не мешают
//! браузерные ограничения, а ключ админа не нужно вписывать каждому другу.

use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::Serialize;

#[derive(Serialize)]
pub struct Gif {
    pub id: String,
    pub preview: String,
    pub url: String,
    pub title: String,
}

/// Кодирование запроса для адреса (кириллица, пробелы, символы).
fn encode(q: &str) -> String {
    let mut out = String::new();
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn search(key: &str, q: &str) -> Result<Vec<Gif>> {
    let q: String = q.trim().chars().take(60).collect();
    let base = if q.is_empty() { "featured?".to_string() } else { format!("search?q={}&", encode(&q)) };
    let url = format!(
        "https://tenor.googleapis.com/v2/{base}key={}&client_key=tuman&limit=24&media_filter=tinygif,gif&locale=ru_RU&contentfilter=medium",
        encode(key)
    );
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).build().into();
    let body = agent
        .get(&url)
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(400) | ureq::Error::StatusCode(401) | ureq::Error::StatusCode(403) => {
                anyhow!("Tenor не принял ключ гифок, проверь его в настройках")
            }
            ureq::Error::StatusCode(429) => anyhow!("Tenor просит подождать, слишком много запросов"),
            other => anyhow!("Tenor не отвечает: {other}"),
        })?
        .body_mut()
        .read_to_string()?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    Ok(v["results"]
        .as_array()
        .map(|r| {
            r.iter()
                .filter_map(|g| {
                    let preview = g["media_formats"]["tinygif"]["url"].as_str()?.to_string();
                    let url = g["media_formats"]["gif"]["url"].as_str().map(String::from).unwrap_or_else(|| preview.clone());
                    Some(Gif {
                        id: g["id"].as_str().unwrap_or_default().to_string(),
                        preview,
                        url,
                        title: g["content_description"].as_str().unwrap_or("GIF").chars().take(80).collect(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    #[test]
    fn encodes_query() {
        assert_eq!(super::encode("кот смешной&x=1"), "%D0%BA%D0%BE%D1%82%20%D1%81%D0%BC%D0%B5%D1%88%D0%BD%D0%BE%D0%B9%26x%3D1");
    }
}
