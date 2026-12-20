//! Full details for one game from the service that listed it (Discover's pages, store games,
//! trailer previews). Port of the TS `metadata/details.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_shared::AgeRating;
use lootden_shared::gameinfo::{GameInfo, GameListing, Trailer};
use serde_json::Value;

use super::Sources;
use super::http::Fetch;
use super::sources::igdb_image;
use crate::images::{steam_cover, steam_header};

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

/// Store HTML as plain text, paragraphs kept.
pub fn strip(html: &str) -> String {
    static STEPS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        vec![
            (re(r"(?i)<br\s*/?>"), "\n"),
            (re(r"(?i)</(p|li|h\d)>"), "\n"),
            (re(r"<[^>]+>"), ""),
            (re(r"&nbsp;"), " "),
            (re(r"&amp;"), "&"),
            (re(r"&quot;"), "\""),
            (re(r"&#39;"), "'"),
            (re(r"\n{3,}"), "\n\n"),
        ]
    });
    let mut s = html.to_string();
    for (r, with) in STEPS.iter() {
        s = r.replace_all(&s, *with).into_owned();
    }
    s.trim().to_string()
}

/// Prefers an official trailer over teasers, gameplay and the rest.
fn pick_trailer(videos: &[Value]) -> Option<&Value> {
    static LAUNCH: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)launch trailer"));
    static TRAILER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)trailer"));
    let named = |r: &Regex| {
        videos
            .iter()
            .find(|v| r.is_match(v["name"].as_str().unwrap_or("")).unwrap_or(false))
    };
    named(&LAUNCH).or_else(|| named(&TRAILER)).or_else(|| videos.first())
}

fn strings(v: &Value, f: impl Fn(&Value) -> Option<String>) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(f).collect()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(String::from)
}

/// "28 Mar, 2017" or "Mar 28, 2017" (Steam's release dates) as YYYY-MM-DD.
pub fn steam_date(s: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let words: Vec<String> = s
        .split([' ', ','])
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect();
    if words.len() != 3 {
        return None;
    }
    let month = |w: &str| MONTHS.iter().position(|m| w.starts_with(m)).map(|i| i + 1);
    let (day, mon) = match (words[0].parse::<u32>(), month(&words[1]), month(&words[0])) {
        (Ok(d), Some(m), _) => (d, m),
        (_, _, Some(m)) => (words[1].parse::<u32>().ok()?, m),
        _ => return None,
    };
    let year: u32 = words[2].parse().ok()?;
    (1..=31).contains(&day).then(|| format!("{year:04}-{mon:02}-{day:02}"))
}

fn listing(provider: &str, id: &str, name: String) -> GameListing {
    GameListing {
        provider: provider.into(),
        provider_id: id.into(),
        name,
        release_date: None,
        date_text: None,
        cover_url: None,
        image_url: None,
        platforms: vec![],
        genres: vec![],
        url: None,
        library_id: None,
        wishlisted: None,
        note: None,
        can_delete: None,
    }
}

/// Full details for one game; None when the service has no such game. Errors are messages.
pub async fn game_info(sources: &Sources, f: &dyn Fetch, provider: &str, id: &str) -> Result<Option<GameInfo>, String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    match provider {
        "igdb" => {
            if !sources.igdb.enabled() {
                return Err("IGDB isn't set up; add its keys under Admin".into());
            }
            let rows = sources
                .igdb
                .post(
                    f,
                    "games",
                    &format!(
                        "fields name,summary,storyline,first_release_date,total_rating,cover.image_id,artworks.image_id,\
                         screenshots.image_id,videos.video_id,videos.name,genres.name,platforms.abbreviation,platforms.name,\
                         involved_companies.developer,involved_companies.company.name,url; where id = {id};"
                    ),
                )
                .await
                .map_err(|e| e.to_string())?;
            let Some(g) = rows.into_iter().next() else {
                return Ok(None);
            };
            let wide = g["artworks"][0]["image_id"]
                .as_str()
                .or(g["screenshots"][0]["image_id"].as_str());
            let videos = g["videos"].as_array().cloned().unwrap_or_default();
            let video = pick_trailer(&videos);
            let date = g["first_release_date"].as_i64();
            let mut l = listing(provider, id, g["name"].as_str().unwrap_or_default().into());
            l.release_date = date.map(|d| {
                crate::scanner::iso_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(d.max(0) as u64))[..10]
                    .to_string()
            });
            l.date_text = date.is_none().then(|| "TBA".into());
            l.cover_url = g["cover"]["image_id"].as_str().map(|c| igdb_image(c, "t_cover_big"));
            l.image_url = wide.map(|w| igdb_image(w, "t_1080p"));
            l.platforms = strings(&g["platforms"], |p| {
                p["abbreviation"]
                    .as_str()
                    .or(p["name"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            });
            l.genres = strings(&g["genres"], |x| text(&x["name"]));
            l.url = text(&g["url"]);
            Ok(Some(GameInfo {
                listing: l,
                summary: text(&g["summary"]).or_else(|| text(&g["storyline"])),
                screenshots: strings(&g["screenshots"], |s| {
                    s["image_id"].as_str().map(|i| igdb_image(i, "t_1080p"))
                })
                .into_iter()
                .take(10)
                .collect(),
                trailer: video
                    .and_then(|v| text(&v["video_id"]))
                    .map(|youtube_id| Trailer::Youtube { youtube_id }),
                rating: g["total_rating"].as_f64().map(|r| r.round() as i64),
                developers: strings(&g["involved_companies"], |c| {
                    (c["developer"].as_bool() == Some(true))
                        .then(|| text(&c["company"]["name"]))
                        .flatten()
                }),
                age_ratings: vec![],
            }))
        }
        "rawg" => {
            if !sources.rawg.enabled() {
                return Err("RAWG isn't set up; add its key under Admin".into());
            }
            let rawg = &sources.rawg;
            let paths = [
                format!("/games/{id}"),
                format!("/games/{id}/screenshots"),
                format!("/games/{id}/movies"),
            ];
            let (g, shots, movies) = tokio::join!(
                rawg.get(f, &paths[0], &[]),
                rawg.get(f, &paths[1], &[]),
                rawg.get(f, &paths[2], &[]),
            );
            let g = g.map_err(|e| e.to_string())?;
            let movies = movies
                .ok()
                .and_then(|m| m["results"].as_array().cloned())
                .unwrap_or_default();
            let movie = pick_trailer(&movies);
            let file = movie.and_then(|m| text(&m["data"]["max"]).or_else(|| text(&m["data"]["480"])));
            let released = g["released"].as_str().filter(|s| !s.is_empty()).map(String::from);
            let mut l = listing(provider, id, g["name"].as_str().unwrap_or_default().into());
            l.date_text = released.is_none().then(|| "TBA".into());
            l.release_date = released;
            l.image_url = text(&g["background_image"]);
            l.platforms = strings(&g["platforms"], |p| text(&p["platform"]["name"]));
            l.genres = strings(&g["genres"], |x| text(&x["name"]));
            l.url = g["slug"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| format!("https://rawg.io/games/{s}"));
            let rating = g["metacritic"].as_i64().or_else(|| {
                g["rating"]
                    .as_f64()
                    .filter(|r| *r != 0.0)
                    .map(|r| (r * 20.0).round() as i64)
            });
            Ok(Some(GameInfo {
                listing: l,
                summary: g["description_raw"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from),
                screenshots: shots
                    .ok()
                    .map(|s| strings(&s["results"], |x| text(&x["image"])))
                    .unwrap_or_default()
                    .into_iter()
                    .take(10)
                    .collect(),
                trailer: file.map(|url| Trailer::File {
                    url,
                    poster: movie.and_then(|m| text(&m["preview"])),
                }),
                rating,
                developers: strings(&g["developers"], |d| text(&d["name"])),
                age_ratings: g["esrb_rating"]["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|r| {
                        vec![AgeRating {
                            organization: "ESRB".into(),
                            rating: r.into(),
                        }]
                    })
                    .unwrap_or_default(),
            }))
        }
        "steam" => {
            let Some(d) = sources.steam.details(f, id).await.map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let date_raw = d["release_date"]["date"].as_str().unwrap_or("");
            let date = steam_date(date_raw);
            let movies = d["movies"].as_array().cloned().unwrap_or_default();
            let movie = pick_trailer(&movies);
            let file = movie.and_then(|m| {
                text(&m["mp4"]["max"])
                    .or_else(|| text(&m["mp4"]["480"]))
                    .or_else(|| text(&m["webm"]["max"]))
                    .or_else(|| text(&m["webm"]["480"]))
            });
            let age = d["required_age"]
                .as_i64()
                .or_else(|| d["required_age"].as_str().and_then(|s| s.trim().parse().ok()))
                .unwrap_or(0);
            let mut l = listing(provider, id, d["name"].as_str().unwrap_or_default().into());
            l.date_text = if date.is_some() {
                None
            } else if date_raw.is_empty() {
                Some("Coming soon".into())
            } else {
                Some(date_raw.into())
            };
            l.release_date = date;
            l.cover_url = Some(steam_cover(id));
            l.image_url = Some(text(&d["screenshots"][0]["path_full"]).unwrap_or_else(|| steam_header(id)));
            l.platforms = vec!["PC".into()];
            l.genres = strings(&d["genres"], |g| text(&g["description"]));
            l.url = Some(format!("https://store.steampowered.com/app/{id}/"));
            Ok(Some(GameInfo {
                listing: l,
                summary: d["short_description"].as_str().filter(|s| !s.is_empty()).map(strip),
                screenshots: strings(&d["screenshots"], |s| text(&s["path_full"]))
                    .into_iter()
                    .take(10)
                    .collect(),
                trailer: file.map(|url| Trailer::File {
                    url,
                    poster: movie.and_then(|m| text(&m["thumbnail"])),
                }),
                rating: d["metacritic"]["score"].as_i64(),
                developers: strings(&d["developers"], text),
                age_ratings: if age > 0 {
                    vec![AgeRating {
                        organization: "STEAM".into(),
                        rating: format!("{age}+"),
                    }]
                } else {
                    vec![]
                },
            }))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_dates_and_strips_html() {
        assert_eq!(steam_date("28 Mar, 2017").as_deref(), Some("2017-03-28"));
        assert_eq!(steam_date("Mar 28, 2017").as_deref(), Some("2017-03-28"));
        assert_eq!(steam_date("Q1 2027"), None);
        assert_eq!(strip("<p>Hi&nbsp;<b>there</b></p><br>x"), "Hi there\n\nx");
    }
}
