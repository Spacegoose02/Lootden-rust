//! File host links turned into plain downloads: MediaFire, Datanodes and other XFileSharing
//! sites, Pixeldrain, Buzzheavier, Google Drive, and direct file links. Port of the TS
//! `direct/hosts.ts`.

use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use fancy_regex::Regex;
use futures_util::StreamExt;
use serde_json::Value;

use crate::metadata::http::{Fetch, Req, Resp, query};

/// A file host's page turned into something that can be downloaded with a plain GET.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLink {
    /// The host it came from, for the UI ("MediaFire", "Datanodes", "Direct link").
    pub host: String,
    /// Direct file URL. These usually expire, so they're resolved again before each download.
    pub url: String,
    pub file_name: Option<String>,
    pub size_bytes: Option<i64>,
    /// Extra headers the host wants on the download itself (cookies, referer).
    pub headers: Vec<(String, String)>,
}

/// Why a link can't be fetched: something the host said (`Link`), or the network (`Net`, which
/// gets "Couldn't reach <host>" in front).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    Link(String),
    Net(String),
}

impl From<String> for Fail {
    fn from(e: String) -> Self {
        Fail::Net(e)
    }
}

type R<T> = Result<T, Fail>;

fn link_err<T>(m: impl Into<String>) -> R<T> {
    Err(Fail::Link(m.into()))
}

const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";
const TIMEOUT: Duration = Duration::from_secs(30);

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

fn first(r: &Regex, s: &str) -> Option<String> {
    r.captures(s)
        .ok()
        .flatten()
        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
}

fn is(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

fn browser(req: Req) -> Req {
    req.header("User-Agent", UA)
        .header("Accept-Language", "en-US,en;q=0.9")
        .timeout(TIMEOUT)
}

fn decode(s: &str) -> String {
    static APOS: LazyLock<Regex> = LazyLock::new(|| re(r"&#0?39;"));
    let s = s.replace("&amp;", "&").replace("&quot;", "\"");
    APOS.replace_all(&s, "'").replace("&lt;", "<").replace("&gt;", ">")
}

/// JavaScript's `decodeURIComponent`: None where it would throw.
pub fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// File name from a Content-Disposition header (RFC 5987 form first).
pub fn disposition_name(header: Option<&str>) -> Option<String> {
    static STAR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)filename\*\s*=\s*(?:[\w-]+)?''([^;]+)"));
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)filename\s*=\s*"([^"]+)""#));
    static PLAIN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)filename\s*=\s*([^;]+)"));
    let h = header?;
    if let Some(star) = first(&STAR, h) {
        let t = star.trim();
        let t = t.strip_prefix('"').unwrap_or(t);
        let t = t.strip_suffix('"').unwrap_or(t);
        if let Some(d) = decode_uri_component(t) {
            return Some(d);
        }
    }
    first(&QUOTED, h).or_else(|| first(&PLAIN, h).map(|p| p.trim().to_string()))
}

/// The last path segment of a URL, when it looks like a file name.
pub fn url_file_name(url: &str) -> Option<String> {
    static FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.[a-z0-9]{1,5}$"));
    let u = url::Url::parse(url).ok()?;
    let last = u.path().split('/').rfind(|s| !s.is_empty()).unwrap_or("");
    let last = decode_uri_component(last)?;
    is(&FILE, &last).then_some(last)
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn size_from(headers: &[(String, String)]) -> Option<i64> {
    static RANGE: LazyLock<Regex> = LazyLock::new(|| re(r"/(\d+)$"));
    let n = header(headers, "content-range")
        .and_then(|r| first(&RANGE, r))
        .or_else(|| header(headers, "content-length").map(String::from))?;
    n.trim().parse::<i64>().ok().filter(|n| *n > 0)
}

fn is_html(headers: &[(String, String)]) -> bool {
    static HTML: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)text/html|application/xhtml"));
    is(&HTML, header(headers, "content-type").unwrap_or(""))
}

fn text(r: &Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

async fn page(fetch: &dyn Fetch, url: &str) -> R<(Resp, String)> {
    let res = fetch.fetch(browser(Req::get(url))).await?;
    if res.status == 404 || res.status == 410 {
        return link_err("The file host says this file doesn't exist (removed or a wrong link)");
    }
    if !res.ok() && !(300..400).contains(&res.status) {
        return link_err(format!("The file host answered HTTP {}", res.status));
    }
    let html = text(&res);
    Ok((res, html))
}

/// The cookies a response sets, as a Cookie header value.
fn cookies_of(r: &Resp) -> String {
    r.headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, v)| v.split(';').next().map(str::trim).filter(|c| !c.is_empty()))
        .collect::<Vec<_>>()
        .join("; ")
}

fn join_cookies(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("; ")
}

fn path_segments(url: &str) -> Vec<String> {
    url::Url::parse(url)
        .map(|u| {
            u.path()
                .split('/')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

// ---- MediaFire ------------------------------------------------------------------------------

async fn mediafire(url: &str, fetch: &dyn Fetch) -> R<ResolvedLink> {
    static FOLDER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)/folder/"));
    static BUTTON: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)<a[^>]+id=["']downloadButton["'][^>]*>"#));
    static SCRAMBLED: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)data-scrambled-url=["']([^"']+)["']"#));
    static HREF: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)href=["'](https?://[^"']+)["']"#));
    static ANY: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)(https?://download\d*\.mediafire\.com/[^"'\s<>]+)"#));
    static GONE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)dangerous|blocked|this file is no longer available|file removed"));
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?i)<div[^>]+class=["'][^"']*\bfilename\b[^"']*["'][^>]*>([^<]+)<"#));
    static SIZE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\(([\d.]+)\s*(KB|MB|GB)\)"));
    if is(&FOLDER, url) {
        return link_err("That's a MediaFire folder; paste the link of each file in it instead");
    }
    let (_, html) = page(fetch, url).await?;
    // The button holds the link, either plainly or base64-encoded in data-scrambled-url.
    let button = BUTTON
        .find(&html)
        .ok()
        .flatten()
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    let direct = match first(&SCRAMBLED, &button) {
        Some(s) => base64::engine::general_purpose::STANDARD
            .decode(s.as_bytes())
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned()),
        None => first(&HREF, &button),
    }
    .or_else(|| first(&ANY, &html));
    let Some(direct) = direct else {
        if is(&GONE, &html) {
            return link_err("MediaFire has removed or blocked this file");
        }
        return link_err("Couldn't find the download button on the MediaFire page");
    };
    let direct = decode(&direct);
    let name = first(&NAME, &html)
        .map(|n| n.trim().to_string())
        .or_else(|| url_file_name(&direct));
    let size = SIZE.captures(&button).ok().flatten().and_then(|c| {
        let n: f64 = c[1].parse().ok()?;
        let power = match c[2].to_uppercase().as_str() {
            "KB" => 1,
            "MB" => 2,
            _ => 3,
        };
        Some((n * 1024f64.powi(power)).round() as i64)
    });
    Ok(ResolvedLink {
        host: "MediaFire".into(),
        url: direct,
        file_name: name.map(|n| decode(&n)),
        size_bytes: size,
        headers: Vec::new(),
    })
}

// ---- Datanodes and other XFileSharing sites -------------------------------------------------

/// A hidden form field's value on an XFileSharing download page.
fn field(html: &str, name: &str) -> Option<String> {
    let a = re(&format!(
        r#"(?i)<input[^>]+name=["']{name}["'][^>]*value=["']([^"']*)["']"#
    ));
    let b = re(&format!(
        r#"(?i)<input[^>]+value=["']([^"']*)["'][^>]*name=["']{name}["']"#
    ));
    first(&a, html).or_else(|| first(&b, html))
}

/// Where an XFileSharing "free download" form leads: a redirect, JSON, or a link in the page.
fn follow_xfs(res: &Resp, base: &str, host: &str, cookie: &str) -> Option<ResolvedLink> {
    static LINKS: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)href=["'](https?://[^"']+)["']"#));
    static FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(rar|zip|7z|iso|exe|bin|r\d\d|\d{3})($|\?)"));
    static PATHLIKE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)/(d|dl|files?|cgi-bin/dl\.cgi)/[^?#]+\.[a-z0-9]{2,5}($|\?)"));
    let referer = || vec![("Referer".to_string(), base.to_string())];
    if let Some(location) = header(&res.headers, "location") {
        let direct = url::Url::parse(base)
            .and_then(|b| b.join(location))
            .map(|u| u.to_string())
            .unwrap_or_else(|_| location.to_string());
        let mut headers = referer();
        if !cookie.is_empty() {
            headers.insert(0, ("Cookie".into(), cookie.into()));
        }
        return Some(ResolvedLink {
            host: host.into(),
            file_name: url_file_name(&direct),
            url: direct,
            size_bytes: None,
            headers,
        });
    }
    let body = text(res);
    if let Ok(j) = serde_json::from_str::<Value>(&body) {
        let direct = ["url", "link", "direct_link"]
            .iter()
            .find_map(|k| j[*k].as_str().filter(|s| !s.is_empty()));
        if let Some(d) = direct {
            let d = decode_uri_component(d).unwrap_or_else(|| d.to_string());
            return Some(ResolvedLink {
                host: host.into(),
                file_name: url_file_name(&d),
                url: d,
                size_bytes: None,
                headers: referer(),
            });
        }
    }
    // The page after the form usually has one big link straight to the file.
    let links: Vec<String> = LINKS
        .captures_iter(&body)
        .filter_map(|c| c.ok().map(|c| decode(&c[1])))
        .collect();
    let direct = links
        .iter()
        .find(|l| is(&FILE, l))
        .or_else(|| links.iter().find(|l| is(&PATHLIKE, l)))?;
    Some(ResolvedLink {
        host: host.into(),
        url: direct.clone(),
        file_name: url_file_name(direct),
        size_bytes: None,
        headers: referer(),
    })
}

async fn xfile_sharing(
    url: &str,
    fetch: &dyn Fetch,
    host: &str,
    first_page: Option<(Resp, String)>,
) -> R<ResolvedLink> {
    static STEP1: LazyLock<Regex> = LazyLock::new(|| {
        re(r#"(?i)name=["']op["'][^>]*value=["']download1["']|value=["']download1["'][^>]*name=["']op["']"#)
    });
    let (res, mut html) = match first_page {
        Some(p) => p,
        None => page(fetch, url).await?,
    };
    let mut cookie = cookies_of(&res);
    let segs = path_segments(url);
    let code = field(&html, "id").or_else(|| segs.first().cloned()).unwrap_or_default();
    if code.is_empty() {
        return link_err(format!("Couldn't find the file on the {host} page"));
    }
    let fname = field(&html, "fname")
        .or_else(|| segs.get(1).cloned())
        .unwrap_or_default();
    let post = |op: &'static str, html: String, cookie: String| {
        let (code, fname) = (code.clone(), fname.clone());
        async move {
            let rand = field(&html, "rand").unwrap_or_default();
            let referer = field(&html, "referer").unwrap_or_default();
            let mut pairs = vec![
                ("op", op),
                ("id", code.as_str()),
                ("rand", rand.as_str()),
                ("referer", referer.as_str()),
                ("method_free", "Free Download >>"),
                ("method_premium", ""),
            ];
            if !fname.is_empty() {
                pairs.push(("fname", fname.as_str()));
            }
            let mut req = browser(Req::post(url, query(&pairs)))
                .no_redirects()
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("Referer", url);
            if !cookie.is_empty() {
                req = req.header("Cookie", cookie);
            }
            fetch.fetch(req).await
        }
    };
    // Some sites have a first "download1" step that leads to the real form.
    if is(&STEP1, &html) {
        let r = post("download1", html.clone(), cookie.clone()).await?;
        cookie = join_cookies(&[&cookie, &cookies_of(&r)]);
        html = text(&r);
    }
    let second = post("download2", html, cookie.clone()).await?;
    if second.status == 404 {
        return link_err(format!("{host} says this file doesn't exist"));
    }
    let all = join_cookies(&[&cookie, &cookies_of(&second)]);
    let Some(mut found) = follow_xfs(&second, url, host, &all) else {
        return link_err(format!(
            "{host} didn't hand over a download link (it may want a captcha or a premium account)"
        ));
    };
    if found.file_name.is_none() && !fname.is_empty() {
        found.file_name = Some(decode_uri_component(&fname).unwrap_or(fname));
    }
    Ok(found)
}

async fn datanodes(url: &str, fetch: &dyn Fetch) -> R<ResolvedLink> {
    let u = url::Url::parse(url).map_err(|e| Fail::Net(e.to_string()))?;
    let segs = path_segments(url);
    let Some(code) = segs.first() else {
        return link_err("That Datanodes link has no file code in it");
    };
    let name = segs.get(1);
    let origin = u.origin().ascii_serialization();
    // Datanodes takes the form straight away; the cookies are what its own page would set.
    let target = format!("{origin}/download");
    let cookie = match name {
        Some(n) => format!("lang=english; file_code={code}; file_name={n}"),
        None => format!("lang=english; file_code={code}"),
    };
    let body = query(&[
        ("op", "download2"),
        ("id", code),
        ("rand", ""),
        ("referer", &target),
        ("method_free", "Free Download >>"),
        ("method_premium", ""),
        ("adblock_detected", ""),
    ]);
    let res = fetch
        .fetch(
            browser(Req::post(&target, body))
                .no_redirects()
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("Referer", url)
                .header("Origin", origin.clone())
                .header("Cookie", cookie.clone()),
        )
        .await?;
    if res.status == 404 {
        return link_err("Datanodes says this file doesn't exist");
    }
    if let Some(mut found) = follow_xfs(&res, url, "Datanodes", &cookie) {
        if found.file_name.is_none()
            && let Some(n) = name
        {
            found.file_name = Some(decode_uri_component(n).unwrap_or_else(|| n.clone()));
        }
        return Ok(found);
    }
    // Fall back to the page's own form, in case Datanodes changed its shortcut.
    xfile_sharing(url, fetch, "Datanodes", None).await
}

// ---- Smaller hosts with simple rules ---------------------------------------------------------

async fn pixeldrain(url: &str, fetch: &dyn Fetch) -> R<ResolvedLink> {
    static ID: LazyLock<Regex> = LazyLock::new(|| re(r"/(?:u|api/file)/([\w-]+)"));
    let u = url::Url::parse(url).map_err(|e| Fail::Net(e.to_string()))?;
    let Some(id) = first(&ID, u.path()) else {
        return link_err("That Pixeldrain link has no file id (lists aren't supported; paste each file)");
    };
    let origin = u.origin().ascii_serialization();
    // The download still works without the details.
    let info = fetch
        .fetch(browser(Req::get(format!("{origin}/api/file/{id}/info"))).timeout(Duration::from_secs(20)))
        .await
        .ok()
        .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
        .unwrap_or(Value::Null);
    Ok(ResolvedLink {
        host: "Pixeldrain".into(),
        url: format!("{origin}/api/file/{id}?download"),
        file_name: info["name"].as_str().map(String::from),
        size_bytes: info["size"].as_i64(),
        headers: Vec::new(),
    })
}

async fn buzzheavier(url: &str, fetch: &dyn Fetch) -> R<ResolvedLink> {
    let u = url::Url::parse(url).map_err(|e| Fail::Net(e.to_string()))?;
    let Some(id) = path_segments(url).into_iter().next() else {
        return link_err("That Buzzheavier link has no file id");
    };
    let origin = u.origin().ascii_serialization();
    let res = fetch
        .fetch(
            browser(Req::get(format!("{origin}/{id}/download")))
                .no_redirects()
                .header("HX-Request", "true")
                .header("HX-Current-URL", format!("{origin}/{id}"))
                .header("Referer", format!("{origin}/{id}")),
        )
        .await?;
    let Some(direct) = header(&res.headers, "hx-redirect").or_else(|| header(&res.headers, "location")) else {
        return link_err("Buzzheavier didn't hand over a download link");
    };
    let direct = u
        .join(direct)
        .map(|d| d.to_string())
        .unwrap_or_else(|_| direct.to_string());
    Ok(ResolvedLink {
        host: "Buzzheavier".into(),
        url: direct,
        file_name: None,
        size_bytes: None,
        headers: Vec::new(),
    })
}

fn google_drive(url: &str) -> R<ResolvedLink> {
    static ID: LazyLock<Regex> = LazyLock::new(|| re(r"/file/d/([\w-]+)"));
    let u = url::Url::parse(url).map_err(|e| Fail::Net(e.to_string()))?;
    let id = first(&ID, u.path()).or_else(|| u.query_pairs().find(|(k, _)| k == "id").map(|(_, v)| v.into_owned()));
    let Some(id) = id.filter(|i| !i.is_empty()) else {
        return link_err("That Google Drive link has no file id (folders aren't supported)");
    };
    // confirm=t skips the "can't scan this file for viruses" page for big files.
    Ok(ResolvedLink {
        host: "Google Drive".into(),
        url: format!("https://drive.usercontent.google.com/download?id={id}&export=download&confirm=t"),
        file_name: None,
        size_bytes: None,
        headers: Vec::new(),
    })
}

/// Anything else: a direct file link, or a page with an XFileSharing download form.
async fn generic(url: &str, fetch: &dyn Fetch) -> R<ResolvedLink> {
    static FORM: LazyLock<Regex> = LazyLock::new(|| {
        re(r#"(?i)name=["']op["'][^>]*value=["']download[12]["']|value=["']download[12]["'][^>]*name=["']op["']"#)
    });
    // Opened as a stream, so a big file whose host ignores the range isn't read here.
    let res = tokio::time::timeout(TIMEOUT, fetch.open(browser(Req::get(url)).header("Range", "bytes=0-0")))
        .await
        .map_err(|_| Fail::Net("no answer within 30s".into()))??;
    if !(200..300).contains(&res.status) {
        return link_err(format!("The link answered HTTP {}", res.status));
    }
    if !is_html(&res.headers) {
        return Ok(ResolvedLink {
            host: "Direct link".into(),
            url: url.into(),
            file_name: disposition_name(header(&res.headers, "content-disposition")).or_else(|| url_file_name(url)),
            size_bytes: size_from(&res.headers),
            headers: Vec::new(),
        });
    }
    let headers = res.headers.clone();
    let status = res.status;
    let mut body = Vec::new();
    let mut stream = res.body;
    while let Some(chunk) = tokio::time::timeout(TIMEOUT, stream.next())
        .await
        .map_err(|_| Fail::Net("no answer within 30s".into()))?
    {
        body.extend(chunk?);
    }
    let html = String::from_utf8_lossy(&body).into_owned();
    if is(&FORM, &html) {
        let host = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
            .unwrap_or_default();
        let first_page = Resp { status, headers, body };
        return xfile_sharing(url, fetch, &host, Some((first_page, html))).await;
    }
    link_err("That link is a web page, not a file, and LootDen doesn't know this host yet")
}

/// Hosts LootDen knows by name. Anything else goes through the generic resolver.
pub const HOSTS: [&str; 5] = ["MediaFire", "Datanodes", "Pixeldrain", "Buzzheavier", "Google Drive"];

fn known_host(h: &str) -> Option<&'static str> {
    static RULES: LazyLock<[(Regex, &'static str); 5]> = LazyLock::new(|| {
        [
            (re(r"(?i)(^|\.)mediafire\.com$"), "MediaFire"),
            (re(r"(?i)(^|\.)datanodes\.to$"), "Datanodes"),
            (re(r"(?i)(^|\.)pixeldrain\.(com|net)$"), "Pixeldrain"),
            (
                re(r"(?i)(^|\.)(buzzheavier\.com|bzzhr\.co|fuckingfast\.net)$"),
                "Buzzheavier",
            ),
            (re(r"(?i)^(drive|docs)\.google\.com$"), "Google Drive"),
        ]
    });
    RULES.iter().find(|(r, _)| is(r, h)).map(|(_, n)| *n)
}

/// Hosts that need an account or a browser, so they fail with a clear message instead of a vague one.
fn unsupported_host(h: &str) -> Option<&'static str> {
    static RULES: LazyLock<[(Regex, &'static str); 4]> = LazyLock::new(|| {
        [
            (re(r"(?i)(^|\.)gofile\.io$"), "Gofile"),
            (re(r"(?i)(^|\.)1fichier\.com$"), "1fichier"),
            (re(r"(?i)(^|\.)mega\.(nz|co\.nz)$"), "MEGA"),
            (re(r"(?i)(^|\.)rapidgator\.net$"), "Rapidgator"),
        ]
    });
    RULES.iter().find(|(r, _)| is(r, h)).map(|(_, n)| *n)
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .unwrap_or_default()
}

/// Normalises pasted text into the links in it, one per line or separated by spaces.
pub fn parse_links(text: &str) -> Vec<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)https?://[^\s<>"']+"#));
    let mut out: Vec<String> = Vec::new();
    for m in LINK.find_iter(text).filter_map(|m| m.ok()) {
        let l = m.as_str().trim_end_matches([')', ',', '.', ';']).to_string();
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

/// Whether LootDen knows the link's host ("known"), knows it can't use it ("unsupported"),
/// or will try it as a plain download ("generic").
pub fn host_support(url: &str) -> &'static str {
    let h = host_of(url);
    if known_host(&h).is_some() {
        "known"
    } else if unsupported_host(&h).is_some() {
        "unsupported"
    } else {
        "generic"
    }
}

pub fn host_name(url: &str) -> String {
    let h = host_of(url);
    known_host(&h)
        .or_else(|| unsupported_host(&h))
        .map(String::from)
        .unwrap_or_else(|| h.trim_start_matches("www.").to_string())
}

/// Turns a file host link into a direct download, or says why it can't.
pub async fn resolve_link(url: &str, fetch: &dyn Fetch) -> Result<ResolvedLink, String> {
    let Ok(u) = url::Url::parse(url) else {
        return Err("That isn't a link".into());
    };
    if !matches!(u.scheme(), "http" | "https") {
        return Err("Only http and https links can be downloaded".into());
    }
    let h = u.host_str().unwrap_or_default();
    if let Some(name) = unsupported_host(h) {
        return Err(format!(
            "{name} needs an account or a browser to download, so LootDen can't fetch it on its own"
        ));
    }
    let rule = known_host(h);
    let r = match rule {
        Some("MediaFire") => mediafire(url, fetch).await,
        Some("Datanodes") => datanodes(url, fetch).await,
        Some("Pixeldrain") => pixeldrain(url, fetch).await,
        Some("Buzzheavier") => buzzheavier(url, fetch).await,
        Some(_) => google_drive(url),
        None => generic(url, fetch).await,
    };
    r.map_err(|f| match f {
        Fail::Link(m) => m,
        Fail::Net(m) => format!("Couldn't reach {}: {m}", rule.unwrap_or(h)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_links_and_names() {
        assert_eq!(
            parse_links("grab these:\nhttps://a.com/x (part 1)\n https://b.com/y, https://a.com/x"),
            ["https://a.com/x", "https://b.com/y"]
        );
        assert_eq!(
            disposition_name(Some("attachment; filename*=UTF-8''Caf%C3%A9.zip")).as_deref(),
            Some("Café.zip")
        );
        assert_eq!(
            disposition_name(Some("attachment; filename=\"A B.rar\"")).as_deref(),
            Some("A B.rar")
        );
        assert_eq!(
            url_file_name("https://x.com/d/Cool%20Game.rar?x=1").as_deref(),
            Some("Cool Game.rar")
        );
        assert_eq!(url_file_name("https://x.com/get"), None);
        assert_eq!(host_name("https://www.example.com/x"), "example.com");
        assert_eq!(host_name("https://gofile.io/d/x"), "Gofile");
        assert_eq!(decode_uri_component("%E0%A4%A"), None);
    }
}
