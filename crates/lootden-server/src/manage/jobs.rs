//! Uploads an admin asked a PC for: refreshing the library copy of a game from a PC with a newer
//! one (`catalog/refresh.ts`) and sharing DLC a PC installed outside LootDen
//! (`catalog/dlcshare.ts`). Both hand the PC a one-time ticket, so it can upload without an admin
//! profile signed in, and both are kept in memory as in the TS server.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine;
use lootden_shared::collate::locale_compare;
use lootden_shared::dlc::package_names_dlc;
use lootden_shared::platforms::PC_PLATFORM;
use lootden_shared::presence::{
    DlcCandidate, DlcCandidatePc, DlcItem, DlcShareJob, JobState, RefreshCandidate, RefreshCandidatePc, RefreshEntry,
    RefreshJob,
};
use lootden_shared::{GameDetail, PackageKind, compare_version};
use rusqlite::Connection;
use std::cmp::Ordering;

use crate::Library;
use crate::family::now_ms;
use crate::presence::{Presence, ToPc, copies_by_pc, dlc_by_pc};
use crate::scanner::iso_time;

/// A PC that hasn't picked up a job in a day (switched off) gives up.
const WAIT_MS: i64 = 86_400_000;

fn ticket() -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(crate::auth::random_bytes::<24>())
}

fn started_at(ms: i64) -> String {
    iso_time(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms.max(0) as u64))
}

fn failure(message: &str) -> String {
    let m = if message.is_empty() {
        "The PC couldn't upload it"
    } else {
        message
    };
    m.chars().take(300).collect()
}

/// A job with when it started, in milliseconds.
struct Timed<T> {
    job: T,
    at: i64,
}

trait Job {
    fn state(&self) -> JobState;
    fn set_failed(&mut self, message: String);
    fn device(&self) -> &str;
}

impl Job for RefreshJob {
    fn state(&self) -> JobState {
        self.state
    }
    fn set_failed(&mut self, message: String) {
        self.state = JobState::Failed;
        self.message = Some(message);
    }
    fn device(&self) -> &str {
        &self.device
    }
}

impl Job for DlcShareJob {
    fn state(&self) -> JobState {
        self.state
    }
    fn set_failed(&mut self, message: String) {
        self.state = JobState::Failed;
        self.message = Some(message);
    }
    fn device(&self) -> &str {
        &self.device
    }
}

/// Jobs by ticket, with the TS `Map`'s expiry rules.
struct Book<T>(HashMap<String, Timed<T>>);

impl<T: Job + Clone> Book<T> {
    fn expire(&mut self, t: i64) {
        self.0.retain(|_, j| {
            if j.job.state() == JobState::Waiting && t - j.at > WAIT_MS {
                let m = format!("{} didn't come on within a day", j.job.device());
                j.job.set_failed(m);
            }
            t - j.at <= 7 * WAIT_MS
        });
    }

    fn list(&mut self) -> Vec<T> {
        self.expire(now_ms());
        let mut all: Vec<&Timed<T>> = self.0.values().collect();
        all.sort_by_key(|j| std::cmp::Reverse(j.at));
        all.into_iter().map(|j| j.job.clone()).collect()
    }

    /// Waiting or uploading.
    fn open(&mut self, ticket: Option<&str>) -> Option<&mut T> {
        self.expire(now_ms());
        let job = &mut self.0.get_mut(ticket?)?.job;
        matches!(job.state(), JobState::Waiting | JobState::Uploading).then_some(job)
    }

    fn busy(&self, pred: impl Fn(&T) -> bool) -> Option<&T> {
        self.0
            .values()
            .map(|j| &j.job)
            .find(|j| pred(j) && matches!(j.state(), JobState::Waiting | JobState::Uploading))
    }

    fn fail(&mut self, ticket: &str, message: &str) {
        if let Some(j) = self.0.get_mut(ticket)
            && j.job.state() != JobState::Done
        {
            j.job.set_failed(failure(message));
        }
    }
}

impl<T> Default for Book<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

/// Refreshes and DLC shares under way.
#[derive(Default)]
pub struct PcUploads {
    refreshes: Mutex<Book<RefreshJob>>,
    dlc: Mutex<Book<DlcShareJob>>,
}

/// A PC's version is worth a refresh: newer than the library copy, and at least the newest update.
fn newer(version: &str, game: &GameDetail) -> bool {
    let s = &game.summary;
    if let Some(v) = s.version.as_deref().filter(|v| !v.is_empty())
        && compare_version(version, v) != Ordering::Greater
    {
        return false;
    }
    if let Some(v) = s.latest_version.as_deref().filter(|v| !v.is_empty())
        && compare_version(version, v) == Ordering::Less
    {
        return false;
    }
    s.version.as_deref().is_some_and(|v| !v.is_empty()) || s.latest_version.as_deref().is_some_and(|v| !v.is_empty())
}

fn is_pc_game(g: &GameDetail) -> bool {
    g.summary.kind == PackageKind::Game && g.summary.platform == PC_PLATFORM
}

fn brief(g: &GameDetail) -> RefreshEntry {
    RefreshEntry {
        id: g.summary.id.clone(),
        title: g.summary.title.clone(),
        version: g.summary.version.clone(),
        size_bytes: g.summary.size_bytes,
    }
}

/// The DLC in `items` the server has no package for yet.
fn missing(game: &GameDetail, items: &[DlcItem]) -> Vec<DlcItem> {
    let packages: Vec<&str> = game
        .addons
        .iter()
        .filter(|a| a.kind == PackageKind::Dlc)
        .map(|a| a.title.as_str())
        .collect();
    items
        .iter()
        .filter(|i| {
            !packages
                .iter()
                .any(|p| package_names_dlc(p, &i.name, &game.summary.title))
        })
        .cloned()
        .collect()
}

impl PcUploads {
    // ---- Refreshing library copies ------------------------------------------------------

    /// Library games a PC has a newer copy of, with what a refresh would clear out.
    pub fn refresh_candidates(&self, c: &Connection, lib: &Library) -> anyhow::Result<Vec<RefreshCandidate>> {
        let mut by_game: Vec<(String, Vec<RefreshCandidatePc>)> = Vec::new();
        for (device, online, copies) in copies_by_pc(c)? {
            for copy in copies {
                let pc = RefreshCandidatePc {
                    device: device.clone(),
                    version: copy.version,
                    from_exe: copy.from_exe,
                    online,
                };
                match by_game.iter_mut().find(|(g, _)| *g == copy.game_id) {
                    Some((_, pcs)) => pcs.push(pc),
                    None => by_game.push((copy.game_id, vec![pc])),
                }
            }
        }
        let mut out = Vec::new();
        for (game_id, all) in by_game {
            let Some(game) = lib.get(c, &game_id)? else { continue };
            if !is_pc_game(&game) {
                continue;
            }
            let mut pcs: Vec<RefreshCandidatePc> = all.into_iter().filter(|p| newer(&p.version, &game)).collect();
            pcs.sort_by(|a, b| compare_version(&b.version, &a.version).then(b.online.cmp(&a.online)));
            let Some(first) = pcs.first() else { continue };
            let Some(plan) = lib.refresh_plan(c, &game_id, &first.version)? else {
                continue;
            };
            // A library copy with no version of its own only counts as behind when updates say so.
            if game.summary.version.as_deref().is_none_or(str::is_empty) && plan.updates.is_empty() {
                continue;
            }
            out.push(RefreshCandidate {
                game_id,
                title: game.summary.title.clone(),
                cover_url: game.summary.cover_url.clone(),
                library_version: game.summary.version.clone(),
                latest_version: game.summary.latest_version.clone(),
                updates: plan.updates.iter().map(brief).collect(),
                old_copies: plan.old_copies.iter().map(brief).collect(),
                size_bytes: game.summary.size_bytes,
                pcs,
            });
        }
        out.sort_by(|a, b| locale_compare(&a.title, &b.title));
        Ok(out)
    }

    /// Refreshes started in the last week, newest first.
    pub fn refresh_jobs(&self) -> Vec<RefreshJob> {
        self.refreshes.lock().expect("jobs lock").list()
    }

    /// Admin: ask a PC to upload its copy of a game. With `version`, the admin says which version
    /// that copy is, for a copy LootDen can't tell is newer (updated outside LootDen, with an exe
    /// that isn't numbered like the releases): the PC needn't have reported it.
    #[allow(clippy::too_many_arguments)]
    pub fn start_refresh(
        &self,
        c: &Connection,
        lib: &Library,
        presence: &Presence,
        game_id: &str,
        device: &str,
        from: &str,
        version: Option<&str>,
    ) -> Result<RefreshJob, String> {
        let db = |e: rusqlite::Error| e.to_string();
        self.refreshes.lock().expect("jobs lock").expire(now_ms());
        let game = lib.get(c, game_id).map_err(db)?.ok_or("No such game")?;
        if !is_pc_game(&game) {
            return Err("Only PC games can be refreshed from a PC".into());
        }
        let title = game.summary.title.clone();
        if let Some(busy) = self.refreshes.lock().expect("jobs lock").busy(|j| j.game_id == game_id) {
            return Err(format!("{} is already uploading {title}", busy.device));
        }
        let said = version.map(|v| {
            let t = v.trim();
            let t = match t.as_bytes() {
                [b'v' | b'V', d, ..] if d.is_ascii_digit() => &t[1..],
                _ => t,
            };
            t.chars().take(40).collect::<String>()
        });
        let to = match said.filter(|s| !s.is_empty()) {
            Some(said) => {
                if !said.chars().any(|c| c.is_ascii_digit()) {
                    return Err("Give the version this PC's copy is at, like 1.4".into());
                }
                if let Some(v) = game.summary.version.as_deref().filter(|v| !v.is_empty())
                    && compare_version(&said, v) != Ordering::Greater
                {
                    return Err(format!("v{said} isn't newer than the library's v{v}"));
                }
                if let Some(v) = game.summary.latest_version.as_deref().filter(|v| !v.is_empty())
                    && compare_version(&said, v) == Ordering::Less
                {
                    return Err(format!(
                        "v{said} is older than the newest update the library has (v{v})"
                    ));
                }
                said
            }
            None => {
                let copy = copies_by_pc(c)
                    .map_err(db)?
                    .into_iter()
                    .find(|(d, _, _)| d == device)
                    .and_then(|(_, _, copies)| copies.into_iter().find(|x| x.game_id == game_id))
                    .ok_or_else(|| format!("{device} doesn't have {title} installed"))?;
                if !newer(&copy.version, &game) {
                    return Err(format!(
                        "{device}'s copy (v{}) isn't newer than the library's",
                        copy.version
                    ));
                }
                copy.version
            }
        };
        let ticket = ticket();
        presence
            .send(
                c,
                device,
                from,
                ToPc::RefreshCopy {
                    game_id: game_id.into(),
                    title: title.clone(),
                    version: to.clone(),
                    ticket: ticket.clone(),
                },
            )
            .map_err(|e| e.message())?;
        let at = now_ms();
        let job = RefreshJob {
            ticket: ticket.clone(),
            game_id: game_id.into(),
            title,
            device: device.into(),
            version: to,
            state: JobState::Waiting,
            message: None,
            started_at: started_at(at),
            new_game_id: None,
        };
        self.refreshes
            .lock()
            .expect("jobs lock")
            .0
            .insert(ticket, Timed { job: job.clone(), at });
        Ok(job)
    }

    /// The refresh a ticket belongs to, while its upload may still arrive.
    pub fn open_refresh(&self, ticket: Option<&str>, game_id: &str) -> Option<RefreshJob> {
        let mut book = self.refreshes.lock().expect("jobs lock");
        book.open(ticket).filter(|j| j.game_id == game_id).cloned()
    }

    /// The new copy is in the library; `cleared` is what moved out to .replaced.
    pub fn finish_refresh(&self, ticket: &str, new_game_id: &str, cleared: &[String]) {
        if let Some(j) = self.refreshes.lock().expect("jobs lock").0.get_mut(ticket) {
            j.job.state = JobState::Done;
            j.job.new_game_id = Some(new_game_id.into());
            j.job.message = (!cleared.is_empty()).then(|| format!("Moved to .replaced: {}", cleared.join(", ")));
        }
    }

    pub fn fail_refresh(&self, ticket: &str, message: &str) {
        self.refreshes.lock().expect("jobs lock").fail(ticket, message);
    }

    // ---- Sharing DLC ----------------------------------------------------------------------

    /// Library games with DLC on a PC that the server doesn't have.
    pub fn dlc_candidates(&self, c: &Connection, lib: &Library) -> anyhow::Result<Vec<DlcCandidate>> {
        let mut by_game: Vec<DlcCandidate> = Vec::new();
        for (device, online, dlc) in dlc_by_pc(c)? {
            for d in dlc {
                let Some(game) = lib.get(c, &d.game_id)? else { continue };
                if !is_pc_game(&game) {
                    continue;
                }
                let missing = missing(&game, &d.items);
                if missing.is_empty() {
                    continue;
                }
                let i = match by_game.iter().position(|x| x.game_id == game.summary.id) {
                    Some(i) => i,
                    None => {
                        by_game.push(DlcCandidate {
                            game_id: game.summary.id.clone(),
                            title: game.summary.title.clone(),
                            cover_url: game.summary.cover_url.clone(),
                            dlc: Vec::new(),
                            pcs: Vec::new(),
                        });
                        by_game.len() - 1
                    }
                };
                let cand = &mut by_game[i];
                for m in &missing {
                    if !cand.dlc.iter().any(|x| x.key == m.key) {
                        cand.dlc.push(m.clone());
                    }
                }
                cand.pcs.push(DlcCandidatePc {
                    device: device.clone(),
                    online,
                    shareable: d.shareable,
                    names: missing.into_iter().map(|m| m.name).collect(),
                });
            }
        }
        // PCs that can upload first, then those that are on, then those with the most.
        for cand in &mut by_game {
            cand.pcs.sort_by(|a, b| {
                b.shareable
                    .cmp(&a.shareable)
                    .then(b.online.cmp(&a.online))
                    .then(b.names.len().cmp(&a.names.len()))
            });
        }
        by_game.sort_by(|a, b| locale_compare(&a.title, &b.title));
        Ok(by_game)
    }

    /// Shares started in the last week, newest first.
    pub fn dlc_jobs(&self) -> Vec<DlcShareJob> {
        self.dlc.lock().expect("jobs lock").list()
    }

    /// Admin: ask a PC to upload the DLC it has for a game that the server doesn't.
    pub fn start_dlc(
        &self,
        c: &Connection,
        lib: &Library,
        presence: &Presence,
        game_id: &str,
        device: &str,
        from: &str,
    ) -> Result<DlcShareJob, String> {
        let db = |e: rusqlite::Error| e.to_string();
        self.dlc.lock().expect("jobs lock").expire(now_ms());
        let game = lib.get(c, game_id).map_err(db)?.ok_or("No such game")?;
        if !is_pc_game(&game) {
            return Err("Only PC games' DLC can be shared from a PC".into());
        }
        let title = game.summary.title.clone();
        if let Some(busy) = self.dlc.lock().expect("jobs lock").busy(|j| j.game_id == game_id) {
            return Err(format!("{} is already uploading DLC for {title}", busy.device));
        }
        let report = dlc_by_pc(c)
            .map_err(db)?
            .into_iter()
            .find(|(d, _, _)| d == device)
            .and_then(|(_, _, dlc)| dlc.into_iter().find(|x| x.game_id == game_id))
            .ok_or_else(|| format!("{device} hasn't reported any DLC for {title}"))?;
        if !report.shareable {
            return Err(format!(
                "{device} can't tell which files are the DLC (the game was installed before LootDen kept file lists, or by a setup program). Use Upload to server on that PC's game page to upload the whole copy instead."
            ));
        }
        let missing = missing(&game, &report.items);
        if missing.is_empty() {
            return Err(format!("The server already has {device}'s DLC for {title}"));
        }
        let ticket = ticket();
        let names: Vec<String> = missing.into_iter().map(|m| m.name).collect();
        presence
            .send(
                c,
                device,
                from,
                ToPc::ShareDlc {
                    game_id: game_id.into(),
                    title: title.clone(),
                    names: names.clone(),
                    ticket: ticket.clone(),
                },
            )
            .map_err(|e| e.message())?;
        let at = now_ms();
        let job = DlcShareJob {
            ticket: ticket.clone(),
            game_id: game_id.into(),
            title,
            device: device.into(),
            names,
            state: JobState::Waiting,
            message: None,
            started_at: started_at(at),
            package_id: None,
        };
        self.dlc
            .lock()
            .expect("jobs lock")
            .0
            .insert(ticket, Timed { job: job.clone(), at });
        Ok(job)
    }

    /// The share a ticket belongs to, while its upload may still arrive.
    pub fn open_dlc(&self, ticket: Option<&str>, game_id: &str) -> Option<DlcShareJob> {
        let mut book = self.dlc.lock().expect("jobs lock");
        book.open(ticket).filter(|j| j.game_id == game_id).cloned()
    }

    /// The DLC package is in the games folder and matched to its game.
    pub fn finish_dlc(&self, ticket: &str, package_id: &str) {
        if let Some(j) = self.dlc.lock().expect("jobs lock").0.get_mut(ticket) {
            j.job.state = JobState::Done;
            j.job.package_id = Some(package_id.into());
        }
    }

    pub fn fail_dlc(&self, ticket: &str, message: &str) {
        self.dlc.lock().expect("jobs lock").fail(ticket, message);
    }

    /// The PC started sending its zip (either kind of job).
    pub fn uploading(&self, ticket: &str) {
        if let Some(j) = self.refreshes.lock().expect("jobs lock").0.get_mut(ticket)
            && j.job.state == JobState::Waiting
        {
            j.job.state = JobState::Uploading;
        }
        if let Some(j) = self.dlc.lock().expect("jobs lock").0.get_mut(ticket)
            && j.job.state == JobState::Waiting
        {
            j.job.state = JobState::Uploading;
        }
    }
}
