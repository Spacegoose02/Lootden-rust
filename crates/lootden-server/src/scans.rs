//! Virus scans before an import joins the library: ClamAV (a clamd container over TCP, or the
//! clamscan command) and, with a key, VirusTotal lookups of the main programs by hash (nothing is
//! uploaded). Anything flagged moves to `.held/` in the games folder until an admin decides.
//! Port of the TS `connectors/scan.ts` and the `/api/scans` routes of `routes/extras.ts`.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path as UrlPath, State},
    routing::{get, post},
};
use fancy_regex::Regex;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::AppState;
use crate::alerts::AlertMeta;
use crate::http::{Admin, AppError, Body};
use crate::metadata::http::{Fetch, Req};
use crate::scanner::now;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub file: String,
    /// What flagged it: the ClamAV signature, or "VirusTotal: 12 engines flag it".
    pub threat: String,
    pub engine: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRecord {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub held_path: Option<String>,
    pub status: String,
    pub findings: Vec<Finding>,
    pub scanned_at: String,
}

/// The `scan` section of the connector settings.
#[derive(Debug, Clone)]
pub struct ScanSettings {
    pub clamav: String,
    pub clamd_host: String,
    pub clamd_port: u16,
    pub virus_total_key: String,
    pub hold: bool,
}

impl ScanSettings {
    pub fn from_json(v: &Value) -> Self {
        Self {
            clamav: v["clamav"].as_str().unwrap_or("off").to_string(),
            clamd_host: v["clamdHost"].as_str().unwrap_or("clamav").to_string(),
            clamd_port: v["clamdPort"].as_u64().map(|p| p as u16).unwrap_or(3310),
            virus_total_key: v["virusTotalKey"].as_str().unwrap_or_default().to_string(),
            hold: v["hold"].as_bool().unwrap_or(true),
        }
    }

    pub fn enabled(&self) -> bool {
        self.clamav != "off" || !self.virus_total_key.is_empty()
    }
}

/// What a scan of a finished import decided.
#[derive(Debug, Clone, Default)]
pub struct Checked {
    /// Where the import is now; None when it was held back.
    pub path: Option<PathBuf>,
    pub findings: Vec<Finding>,
    pub error: Option<String>,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// Parses clamd/clamscan lines like "/path/file: Win.Trojan.Agent FOUND".
pub fn parse_clam_output(out: &str) -> Vec<Finding> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| re(r"^(.*?): (.+) FOUND$"));
    out.split('\n')
        .filter_map(|l| LINE.captures(l).ok().flatten())
        .map(|c| Finding {
            file: c[1].to_string(),
            threat: c[2].to_string(),
            engine: "clamav".into(),
        })
        .collect()
}

/// One command to clamd over TCP (the z-prefixed, NUL-terminated form).
async fn clamd(host: &str, port: u16, command: &str, timeout: Duration) -> Result<String, String> {
    let talk = async {
        let mut sock = tokio::net::TcpStream::connect((host, port)).await?;
        sock.write_all(format!("z{command}\0").as_bytes()).await?;
        let mut out = Vec::new();
        sock.read_to_end(&mut out).await?;
        Ok::<_, std::io::Error>(out)
    };
    match tokio::time::timeout(timeout, talk).await {
        Err(_) => Err("ClamAV took too long".into()),
        Ok(Err(e)) => Err(format!("Can't reach ClamAV at {host}:{port}: {e}")),
        Ok(Ok(out)) => Ok(String::from_utf8_lossy(&out).replace('\0', "\n").trim().to_string()),
    }
}

const NO_CLAMSCAN: &str = "clamscan isn't installed in the container; use a ClamAV container (clamd) instead";

fn files_in(p: &Path, out: &mut Vec<PathBuf>) {
    match std::fs::read_dir(p) {
        Ok(rd) => {
            for e in rd.flatten() {
                match e.file_type() {
                    Ok(t) if t.is_dir() => files_in(&e.path(), out),
                    Ok(t) if t.is_file() => out.push(e.path()),
                    _ => {}
                }
            }
        }
        Err(_) if p.is_file() => out.push(p.to_path_buf()),
        Err(_) => {}
    }
}

fn sha256(file: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(file)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Scans a file or folder; returns what it found (empty when clean). Fails when a scanner fails.
pub async fn scan(s: &ScanSettings, fetch: &dyn Fetch, target: &Path) -> Result<Vec<Finding>, String> {
    static UNREADABLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)No such file|lstat\(\) failed|ERROR$"));
    static FOUND: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)FOUND$"));
    let t = target.to_string_lossy().into_owned();
    let mut found = Vec::new();
    if s.clamav == "clamd" {
        // MULTISCAN reads the files itself, so mount the games folder into the ClamAV container at
        // the same path.
        let out = clamd(
            &s.clamd_host,
            s.clamd_port,
            &format!("MULTISCAN {t}"),
            Duration::from_secs(30 * 60),
        )
        .await?;
        if UNREADABLE.is_match(&out).unwrap_or(false) && !FOUND.is_match(&out).unwrap_or(false) {
            let head: String = out.chars().take(160).collect();
            return Err(format!(
                "ClamAV couldn't read {t}; mount the games folder into the ClamAV container at the same path ({head})"
            ));
        }
        found.extend(parse_clam_output(&out));
    } else if s.clamav == "clamscan" {
        let target = t.clone();
        let out = tokio::task::spawn_blocking(move || {
            std::process::Command::new("clamscan")
                .args(["-r", "--infected", "--no-summary", &target])
                .stdin(std::process::Stdio::null())
                .output()
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| NO_CLAMSCAN.to_string())?;
        // 0 clean, 1 found, 2 error.
        if out.status.code() == Some(2) {
            return Err("clamscan failed".into());
        }
        found.extend(parse_clam_output(&String::from_utf8_lossy(&out.stdout)));
    }
    if !s.virus_total_key.is_empty() {
        found.extend(virus_total(fetch, target, &s.virus_total_key).await?);
    }
    Ok(found)
}

/// Looks up the biggest programs by SHA-256 (the free API allows 4 lookups a minute).
async fn virus_total(fetch: &dyn Fetch, target: &Path, key: &str) -> Result<Vec<Finding>, String> {
    static PROGRAM: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(exe|dll|msi|scr|com|bat|ps1)$"));
    let t = target.to_path_buf();
    let programs = tokio::task::spawn_blocking(move || {
        let mut all = Vec::new();
        files_in(&t, &mut all);
        let mut programs: Vec<(PathBuf, u64)> = all
            .into_iter()
            .filter(|f| PROGRAM.is_match(&f.to_string_lossy()).unwrap_or(false))
            .map(|f| {
                let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                (f, size)
            })
            .collect();
        programs.sort_by_key(|p| std::cmp::Reverse(p.1));
        programs.truncate(4);
        programs
            .into_iter()
            .filter_map(|(f, _)| sha256(&f).ok().map(|h| (f, h)))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (f, hash) in programs {
        let res = fetch
            .fetch(
                Req::get(format!("https://www.virustotal.com/api/v3/files/{hash}"))
                    .header("x-apikey", key)
                    .timeout(Duration::from_secs(30)),
            )
            .await?;
        // 404: VirusTotal hasn't seen this file.
        if res.status == 401 {
            return Err("VirusTotal didn't accept the API key".into());
        }
        if !res.ok() {
            continue;
        }
        let v: Value = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        let malicious = v["data"]["attributes"]["last_analysis_stats"]["malicious"]
            .as_i64()
            .unwrap_or(0);
        // A couple of engines flag nearly every game launcher; three or more is worth a look.
        if malicious >= 3 {
            out.push(Finding {
                file: f.to_string_lossy().into_owned(),
                threat: format!("VirusTotal: {malicious} engines flag it"),
                engine: "virustotal".into(),
            });
        }
    }
    Ok(out)
}

/// Checks each switched-on scanner answers: clamd's PING, clamscan's version, a VirusTotal lookup.
pub async fn test(s: &ScanSettings, fetch: &dyn Fetch) -> Result<String, String> {
    let mut ok = Vec::new();
    if s.clamav == "clamd" {
        let pong = clamd(&s.clamd_host, s.clamd_port, "PING", Duration::from_secs(10)).await?;
        if !pong.contains("PONG") {
            let head: String = pong.chars().take(80).collect();
            return Err(format!(
                "ClamAV at {}:{} answered \"{head}\"",
                s.clamd_host, s.clamd_port
            ));
        }
        ok.push("ClamAV");
    } else if s.clamav == "clamscan" {
        let status = tokio::task::spawn_blocking(|| {
            std::process::Command::new("clamscan")
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| NO_CLAMSCAN.to_string())?;
        if !status.success() {
            return Err("clamscan didn't start".into());
        }
        ok.push("clamscan");
    }
    if !s.virus_total_key.is_empty() {
        // The EICAR test file's hash: every engine knows it.
        let res = fetch
            .fetch(
                Req::get("https://www.virustotal.com/api/v3/files/275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f")
                    .header("x-apikey", s.virus_total_key.clone())
                    .timeout(Duration::from_secs(20)),
            )
            .await?;
        if res.status == 401 || res.status == 403 {
            return Err("VirusTotal didn't accept the API key".into());
        }
        if !res.ok() {
            return Err(format!("VirusTotal answered {}", res.status));
        }
        ok.push("VirusTotal");
    }
    if ok.is_empty() {
        return Err("Scanning is off; pick ClamAV or add a VirusTotal key first".into());
    }
    Ok(format!("{} answered", ok.join(" and ")))
}

pub fn list(c: &Connection) -> rusqlite::Result<Vec<ScanRecord>> {
    c.prepare("SELECT * FROM scans ORDER BY id DESC LIMIT 100")?
        .query_map([], |r| {
            let findings: String = r.get("findings")?;
            Ok(ScanRecord {
                id: r.get("id")?,
                name: r.get("name")?,
                path: r.get("path")?,
                held_path: r.get("held_path")?,
                status: r.get("status")?,
                findings: serde_json::from_str(&findings).unwrap_or_default(),
                scanned_at: r.get("scanned_at")?,
            })
        })?
        .collect()
}

fn record(
    c: &Connection,
    name: &str,
    path: &str,
    held: Option<&str>,
    status: &str,
    findings: &[Finding],
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO scans (name, path, held_path, status, findings, scanned_at) VALUES (?, ?, ?, ?, ?, ?)",
        params![
            name,
            path,
            held,
            status,
            serde_json::to_string(findings).unwrap_or_else(|_| "[]".into()),
            now()
        ],
    )?;
    Ok(())
}

impl AppState {
    async fn scan_settings(&self) -> Result<ScanSettings, AppError> {
        let s = self.with_db(|c, _| Ok(crate::downloads::settings::load(c)?)).await?;
        Ok(ScanSettings::from_json(&s.scan))
    }

    /// Scans a finished import. Clean (or scanning off): returns its path. Flagged with "hold" on:
    /// moves it to `.held/` and returns no path. A broken scanner doesn't block imports; it's
    /// recorded.
    pub async fn scan_import(&self, target: &Path, name: &str) -> Result<Checked, AppError> {
        let s = self.scan_settings().await?;
        if !s.enabled() {
            return Ok(Checked {
                path: Some(target.into()),
                ..Default::default()
            });
        }
        let t = target.to_string_lossy().into_owned();
        let save = |status: &'static str, findings: Vec<Finding>, held: Option<String>| {
            let (n, t) = (name.to_string(), t.clone());
            self.with_db(move |c, _| Ok(record(c, &n, &t, held.as_deref(), status, &findings)?))
        };
        let findings = match scan(&s, self.metadata.fetch.as_ref(), target).await {
            Ok(f) => f,
            Err(e) => {
                save("error", Vec::new(), None).await?;
                return Ok(Checked {
                    path: Some(target.into()),
                    findings: Vec::new(),
                    error: Some(e),
                });
            }
        };
        if findings.is_empty() || !s.hold {
            let status = if findings.is_empty() { "clean" } else { "flagged" };
            save(status, findings.clone(), None).await?;
            return Ok(Checked {
                path: Some(target.into()),
                findings,
                error: None,
            });
        }
        let held_dir = self.library.games_dir().join(".held");
        tokio::fs::create_dir_all(&held_dir)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        let base = target
            .file_name()
            .map(|b| b.to_string_lossy().into_owned())
            .unwrap_or_default();
        let held = held_dir.join(format!("{}-{base}", crate::family::now_ms()));
        tokio::fs::rename(target, &held)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        // Shown relative to the game, since the full path is gone now.
        let shown = findings
            .iter()
            .map(|f| Finding {
                file: f.file.replacen(&t, &base, 1),
                ..f.clone()
            })
            .collect();
        save("flagged", shown, Some(held.to_string_lossy().into_owned())).await?;
        Ok(Checked {
            path: None,
            findings,
            error: None,
        })
    }

    /// Runs on every finished import before it counts as in the library: the virus scan and
    /// its alerts. Returns where the game ended up, or None when it was held back for review.
    /// TS `afterImport`.
    pub async fn after_import(&self, target: &Path, name: &str) -> Result<Option<PathBuf>, String> {
        let r = self.scan_import(target, name).await.map_err(|e| e.message())?;
        if let Some(e) = &r.error {
            tracing::warn!("Virus scan of {name} failed; imported anyway: {e}");
        }
        if !r.findings.is_empty() {
            let body = r
                .findings
                .iter()
                .map(|f| format!("{} in {}", f.threat, f.file))
                .collect::<Vec<_>>()
                .join("\n");
            self.notify(
                "flagged",
                &format!("{name} was flagged"),
                Some(&body),
                Some("/downloads"),
                AlertMeta::default(),
            )
            .await;
        } else if r.path.is_some() {
            self.notify(
                "imported",
                &format!("{name} is in the library"),
                None,
                Some("/library"),
                AlertMeta::default(),
            )
            .await;
        }
        Ok(r.path)
    }

    /// An admin's call on a held import: put it in the library anyway, or delete it.
    pub async fn decide_scan(&self, id: i64, action: &str) -> Result<(), String> {
        let all = self.with_db(|c, _| Ok(list(c)?)).await.map_err(|e| e.message())?;
        let r = all
            .into_iter()
            .find(|x| x.id == id)
            .filter(|r| r.held_path.is_some() && r.status == "flagged")
            .ok_or("Nothing held under that id")?;
        let held = PathBuf::from(r.held_path.unwrap_or_default());
        let path = PathBuf::from(&r.path);
        if action == "release" {
            if tokio::fs::metadata(&path).await.is_ok() {
                let base = path
                    .file_name()
                    .map(|b| b.to_string_lossy().into_owned())
                    .unwrap_or_default();
                return Err(format!("{base} already exists in the games folder"));
            }
            tokio::fs::rename(&held, &path).await.map_err(|e| e.to_string())?;
        } else {
            let gone = if held.is_dir() {
                tokio::fs::remove_dir_all(&held).await
            } else {
                tokio::fs::remove_file(&held).await
            };
            if let Err(e) = gone
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.to_string());
            }
        }
        let status = if action == "release" { "released" } else { "deleted" };
        self.with_db(move |c, _| {
            Ok(c.execute(
                "UPDATE scans SET status = ?, held_path = NULL WHERE id = ?",
                params![status, id],
            )?)
        })
        .await
        .map_err(|e| e.message())?;
        Ok(())
    }
}

// ---- Routes ---------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/scans", get(scans))
        .route("/api/scans/test", post(scan_test))
        .route("/api/scans/{id}", post(decide))
}

async fn scans(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<ScanRecord>>, AppError> {
    Ok(Json(state.with_db(|c, _| Ok(list(c)?)).await?))
}

async fn decide(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(id): UrlPath<String>,
    Body(body): Body,
) -> Result<Json<Vec<ScanRecord>>, AppError> {
    let action = body["action"].as_str().unwrap_or("");
    if action != "release" && action != "delete" {
        return Err(AppError::BadRequest("release or delete".into()));
    }
    let id: i64 = id.parse().unwrap_or(-1);
    state.decide_scan(id, action).await.map_err(AppError::BadRequest)?;
    if action == "release" {
        state.rescan().await?;
    }
    Ok(Json(state.with_db(|c, _| Ok(list(c)?)).await?))
}

async fn scan_test(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let s = state.scan_settings().await?;
    let message = test(&s, state.metadata.fetch.as_ref())
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "ok": true, "message": message })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_clamav_output() {
        assert_eq!(
            parse_clam_output("/g/a.exe: Win.Trojan.X FOUND\n/g/b.dll: OK"),
            vec![Finding {
                file: "/g/a.exe".into(),
                threat: "Win.Trojan.X".into(),
                engine: "clamav".into()
            }]
        );
    }
}
