//! Linked arcade races: PCs that want to race the same game gather here, and each gets a
//! cabinet number in the order it joined. Kept in memory, as in the TS server (routes/arcade.ts):
//! a race only matters while the PCs are sitting at it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use lootden_shared::emulation::{ArcadeLobby, ArcadeMember, arcade_max_cabinets};
use lootden_shared::platforms::arcade_profile_for;

/// A PC that hasn't checked in for this long has left the race.
pub const LOBBY_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone)]
struct Member {
    device: String,
    name: String,
    address: Option<String>,
    joined_at: SystemTime,
    seen_at: SystemTime,
}

#[derive(Default)]
pub struct Lobbies {
    races: Mutex<HashMap<String, Vec<Member>>>,
}

/// Which PC is asking: trimmed, at most 80 characters.
pub fn clean_device(v: Option<&str>) -> Option<String> {
    let d: String = v.unwrap_or("").trim().chars().take(80).collect();
    (!d.is_empty()).then_some(d)
}

/// An IP address, or None for anything else.
pub fn clean_address(v: Option<&str>) -> Option<String> {
    let t = v?.trim();
    ((3..=45).contains(&t.len()) && t.chars().all(|c| c.is_ascii_hexdigit() || c == '.' || c == ':'))
        .then(|| t.to_string())
}

impl Lobbies {
    fn view_locked(races: &mut HashMap<String, Vec<Member>>, game_id: &str, title: &str, source: &str) -> ArcadeLobby {
        let now = SystemTime::now();
        let fresh: Vec<Member> = races
            .get(game_id)
            .map(|m| {
                m.iter()
                    .filter(|m| now.duration_since(m.seen_at).unwrap_or_default() < LOBBY_TIMEOUT)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if fresh.is_empty() {
            races.remove(game_id);
        } else {
            races.insert(game_id.to_string(), fresh.clone());
        }
        let profile = arcade_profile_for(source, title);
        ArcadeLobby {
            game_id: game_id.to_string(),
            max_cabinets: arcade_max_cabinets(profile.as_deref()),
            profile,
            members: fresh
                .iter()
                .enumerate()
                .map(|(i, m)| ArcadeMember {
                    device: m.device.clone(),
                    name: m.name.clone(),
                    address: m.address.clone(),
                    cabinet: i as u32 + 1,
                    joined_at: crate::scanner::iso_time(m.joined_at),
                })
                .collect(),
        }
    }

    fn races(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<Member>>> {
        self.races.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn view(&self, game_id: &str, title: &str, source: &str) -> ArcadeLobby {
        Self::view_locked(&mut self.races(), game_id, title, source)
    }

    /// Joining again keeps the PC's place (and its cabinet number) and counts as still being there.
    pub fn join(
        &self,
        game_id: &str,
        title: &str,
        source: &str,
        device: String,
        name: String,
        address: Option<String>,
    ) -> Result<ArcadeLobby, String> {
        let mut races = self.races();
        let current = Self::view_locked(&mut races, game_id, title, source);
        let members = races.entry(game_id.to_string()).or_default();
        let now = SystemTime::now();
        if let Some(mine) = members
            .iter_mut()
            .find(|m| m.device.to_lowercase() == device.to_lowercase())
        {
            mine.seen_at = now;
            if address.is_some() {
                mine.address = address;
            }
        } else {
            if members.len() as u32 >= current.max_cabinets {
                if members.is_empty() {
                    races.remove(game_id);
                }
                return Err(format!("This race is full: {} PCs at most", current.max_cabinets));
            }
            members.push(Member {
                device,
                name,
                address,
                joined_at: now,
                seen_at: now,
            });
        }
        Ok(Self::view_locked(&mut races, game_id, title, source))
    }

    pub fn leave(&self, game_id: &str, title: &str, source: &str, device: &str) -> ArcadeLobby {
        let mut races = self.races();
        let rest: Vec<Member> = races
            .get(game_id)
            .map(|m| {
                m.iter()
                    .filter(|m| m.device.to_lowercase() != device.to_lowercase())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if rest.is_empty() {
            races.remove(game_id);
        } else {
            races.insert(game_id.to_string(), rest);
        }
        Self::view_locked(&mut races, game_id, title, source)
    }
}
