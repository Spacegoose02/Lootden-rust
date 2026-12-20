//! Things that happen at a time rather than on a request, checked every minute: a kid running
//! out of today's play time while playing, and game night starting within the hour. Port of
//! packages/server/src/alerts/housewatch.ts.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::AppState;
use crate::presence::Viewer;
use crate::push::PushMessage;

/// Who was last reported out of time, and on which day, so it's said once a day.
#[derive(Default)]
pub struct HouseWatch {
    out_of_time: Mutex<HashMap<i64, String>>,
}

impl HouseWatch {
    /// Whether `user` should be reported out of time today (and remembers that they were).
    pub fn first_today(&self, user: i64, today: &str) -> bool {
        let mut seen = self.out_of_time.lock().expect("house watch lock");
        if seen.get(&user).is_some_and(|d| d == today) {
            return false;
        }
        seen.insert(user, today.to_string());
        true
    }
}

impl AppState {
    /// One minute's check.
    pub async fn house_watch_tick(&self) {
        self.time_limit_alerts().await;
        self.game_night_reminders().await;
    }

    async fn time_limit_alerts(&self) {
        let presence = self.presence.clone();
        let Ok((today, playing, kids)) = self
            .with_db(move |c, lib| {
                let today = crate::family::today(c)?;
                let playing = presence.now_playing(
                    c,
                    lib,
                    Viewer {
                        id: None,
                        admin: true,
                        kid: false,
                    },
                )?;
                let kids: Vec<i64> = crate::users::list(c)?
                    .into_iter()
                    .filter(|u| u.kid_mode)
                    .map(|u| u.id)
                    .collect();
                Ok((today, playing, kids))
            })
            .await
        else {
            return;
        };
        for np in playing {
            if !kids.contains(&np.user_id) || np.remaining_seconds.is_none_or(|s| s > 0) {
                continue;
            }
            if !self.house.first_today(np.user_id, &today) {
                continue;
            }
            self.notify(
                "timeLimit",
                &format!("{} reached today's play time", np.name),
                Some(&format!("Still playing {} on {}", np.title, np.device)),
                Some("/requests"),
                Default::default(),
            )
            .await;
        }
    }

    async fn game_night_reminders(&self) {
        let Ok(due) = self
            .with_db(|c, lib| Ok(crate::gamenight::due_reminders(c, lib, 60)?))
            .await
        else {
            return;
        };
        for n in due {
            let night = &n.night;
            let what = night
                .game
                .as_ref()
                .map(|g| format!(" ({})", g.title))
                .unwrap_or_default();
            let players = night
                .players
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
                .join(", ");
            self.notify(
                "gameNight",
                &format!("{} starts in {} minutes{what}", night.title, n.in_minutes),
                (!players.is_empty()).then_some(players.as_str()),
                Some("/game-night"),
                Default::default(),
            )
            .await;
            for p in &night.players {
                self.push_later(
                    p.id,
                    PushMessage {
                        title: format!("🎮 {} in {} minutes", night.title, n.in_minutes),
                        body: night.game.as_ref().map(|g| format!("Playing {}", g.title)),
                        link: Some("/game-night".into()),
                        tag: Some(format!("night-{}", night.id)),
                    },
                );
            }
            crate::integrations::discord::game_night(self, night, Some(n.in_minutes)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn says_it_once_a_day() {
        let w = super::HouseWatch::default();
        assert!(w.first_today(1, "2026-12-20"));
        assert!(!w.first_today(1, "2026-12-20"));
        assert!(w.first_today(2, "2026-12-20"));
        assert!(w.first_today(1, "2026-12-21"));
    }
}
