//! FACEIT (SPEC 3.10): уровень, Elo, изменение за последний матч, последние 5 игр в CS2.
//! FACEIT Data API v4, бесплатный ключ. Запросы идут только к open.faceit.com.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FaceitStats {
    pub nick: String,
    pub level: u8,
    pub elo: u32,
    /// Изменение Elo за последний матч (если знаем прошлое значение)
    pub delta: Option<i32>,
    /// Последние 5 матчей, от нового к старому: true = победа
    pub last5: Vec<bool>,
    pub updated: u64,
}

/// Ник FACEIT: латиница, цифры, _ и -. Так в адрес запроса не попадёт ничего лишнего.
pub fn valid_nick(n: &str) -> bool {
    (2..=32).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn get(agent: &ureq::Agent, key: &str, url: &str) -> Result<serde_json::Value> {
    let mut resp = agent
        .get(url)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Accept", "application/json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(400) | ureq::Error::StatusCode(401) | ureq::Error::StatusCode(403) => {
                anyhow!("FACEIT не принял ключ, проверь его")
            }
            ureq::Error::StatusCode(404) => anyhow!("такого игрока на FACEIT нет"),
            ureq::Error::StatusCode(429) => anyhow!("FACEIT просит подождать, слишком часто"),
            other => anyhow!("FACEIT не отвечает: {other}"),
        })?;
    Ok(serde_json::from_str(&resp.body_mut().read_to_string()?)?)
}

/// Победы и поражения из истории: победа, если команда игрока = победитель.
pub fn results_from_history(history: &serde_json::Value, player_id: &str) -> Vec<bool> {
    history["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|m| {
                    let winner = m["results"]["winner"].as_str()?;
                    let teams = m["teams"].as_object()?;
                    let mine = teams.iter().find(|(_, t)| {
                        t["players"].as_array().is_some_and(|ps| ps.iter().any(|p| p["player_id"] == player_id))
                    })?;
                    Some(mine.0 == winner)
                })
                .take(5)
                .collect()
        })
        .unwrap_or_default()
}

pub fn fetch(key: &str, nick: &str, prev: Option<&FaceitStats>, now_ms: u64) -> Result<FaceitStats> {
    if !valid_nick(nick) {
        bail!("ник FACEIT: только латиница, цифры, _ и -");
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build().into();
    let player = get(&agent, key, &format!("https://open.faceit.com/data/v4/players?nickname={nick}&game=cs2"))?;
    let id = player["player_id"].as_str().ok_or_else(|| anyhow!("FACEIT вернул странный ответ"))?.to_string();
    let cs2 = &player["games"]["cs2"];
    let level = cs2["skill_level"].as_u64().ok_or_else(|| anyhow!("у игрока нет статистики CS2 на FACEIT"))? as u8;
    let elo = cs2["faceit_elo"].as_u64().unwrap_or(0) as u32;
    let history = get(&agent, key, &format!("https://open.faceit.com/data/v4/players/{id}/history?game=cs2&offset=0&limit=5"))?;
    let last5 = results_from_history(&history, &id);
    // Изменение за последний матч: разница с прошлым замером, если с тех пор что-то сыграно.
    let delta = match prev {
        Some(p) if p.nick == nick && p.elo != elo => Some(elo as i32 - p.elo as i32),
        Some(p) if p.nick == nick => p.delta,
        _ => None,
    };
    Ok(FaceitStats { nick: player["nickname"].as_str().unwrap_or(nick).to_string(), level, elo, delta, last5, updated: now_ms })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nick_and_history() {
        assert!(valid_nick("s1mple"));
        assert!(!valid_nick("a&b=c"));
        assert!(!valid_nick("ж"));
        let h = serde_json::json!({"items": [
            {"results": {"winner": "faction1"}, "teams": {"faction1": {"players": [{"player_id": "me"}]}, "faction2": {"players": [{"player_id": "x"}]}}},
            {"results": {"winner": "faction2"}, "teams": {"faction1": {"players": [{"player_id": "me"}]}, "faction2": {"players": [{"player_id": "x"}]}}}
        ]});
        assert_eq!(results_from_history(&h, "me"), vec![true, false]);
    }
}
