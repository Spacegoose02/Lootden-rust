//! Gaming news (pages/News.tsx, components/Videos.tsx): articles from the RSS feeds admins add,
//! and rows of YouTube videos that play in place.

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::Value;

use crate::Route;
use crate::components::{day_month, now_ms, parse_iso_ms};
use crate::layout::{is_admin, use_me};

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// "just now", "3 h ago", "4 d ago", or the day once it's a month old.
pub fn video_ago(iso: Option<&str>) -> String {
    let Some(iso) = iso else { return String::new() };
    let h = parse_iso_ms(iso).map(|t| (now_ms() - t) / 3_600_000.0).unwrap_or(0.0);
    if h < 1.0 {
        return "just now".into();
    }
    if h < 24.0 {
        return format!("{} h ago", h.round());
    }
    let d = (h / 24.0).round();
    if d < 30.0 { format!("{d} d ago") } else { day_month(iso) }
}

#[component]
pub fn News() -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let mut tab = use_signal(|| "articles");
    let news = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move { client.get_json("/api/news").await.map_err(|e| e.message()) }
        }
    });
    // Videos load the first time their tab opens.
    let videos = use_resource(move || {
        let client = client.clone();
        let want = *tab.read() == "videos";
        async move {
            if !want {
                return None;
            }
            Some(client.get_json("/api/videos").await.map_err(|e| e.message()))
        }
    });
    let (items, errors): (Option<Vec<Value>>, Vec<String>) = match &*news.read() {
        None => (None, vec![]),
        Some(Err(e)) => (Some(vec![]), vec![e.clone()]),
        Some(Ok(v)) => (
            Some(v["items"].as_array().cloned().unwrap_or_default()),
            v["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| s(e, "error"))
                .collect(),
        ),
    };
    let Some(items) = items else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let t = *tab.read();
    rsx! {
        div { class: "inline", style: "justify-content: space-between",
            h1 { "Gaming news" }
            div { class: "segmented", role: "tablist",
                for (id , label) in [("articles", "Articles"), ("videos", "Videos")] {
                    button { key: "{id}", role: "tab", aria_selected: t == id, class: if t == id { "active" }, onclick: move |_| tab.set(id), "{label}" }
                }
            }
        }
        if t == "videos" {
            match videos.read().clone().flatten() {
                None => rsx! { p { class: "muted", "Loading…" } },
                Some(Err(e)) => rsx! { p { class: "error small", "Some channels failed: {e}" } },
                Some(Ok(v)) => {
                    let groups = v["groups"].as_array().cloned().unwrap_or_default();
                    let errs: Vec<String> = v["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(String::from)).collect();
                    rsx! {
                        if !errs.is_empty() {
                            p { class: "error small", "Some channels failed: {errs.join(\"; \")}" }
                        }
                        for g in groups.iter().cloned() {
                            VideoRow { key: "{s(&g, \"id\")}", title: s(&g, "title"), videos: g["videos"].as_array().cloned().unwrap_or_default() }
                        }
                        if groups.is_empty() {
                            p { class: "muted",
                                "No video rows yet."
                                if admin { " Add YouTube channels under Admin." }
                            }
                        }
                    }
                }
            }
        } else {
            if !errors.is_empty() {
                p { class: "error small", "Some feeds failed: {errors.join(\"; \")}" }
            }
            if items.is_empty() {
                p { class: "muted",
                    "No feeds yet. "
                    if admin {
                        "Add RSS feeds in "
                        Link { to: Route::Settings { section: "content".into() }, "Settings" }
                        "."
                    } else {
                        "Ask an admin to add some."
                    }
                }
            }
            div { class: "news",
                for i in items {
                    a {
                        key: "{s(&i, \"link\")}{s(&i, \"title\")}",
                        class: "news-item panel",
                        href: "{s(&i, \"link\")}",
                        target: "_blank",
                        rel: "noreferrer",
                        if let Some(img) = i["image"].as_str() {
                            img { src: "{img}", alt: "", loading: "lazy" }
                        }
                        div {
                            p { class: "eyebrow",
                                "{s(&i, \"feedTitle\")}"
                                if let Some(d) = i["publishedAt"].as_str() {
                                    " · {day_month(d)} {d.get(..4).unwrap_or_default()}"
                                }
                            }
                            h3 { "{s(&i, \"title\")}" }
                            p { class: "muted small", "{s(&i, \"summary\")}" }
                        }
                    }
                }
            }
        }
    }
}

/// A row of YouTube videos; choosing one plays it in place.
#[component]
pub fn VideoRow(title: String, videos: Vec<Value>) -> Element {
    let mut playing = use_signal(|| None::<Value>);
    if videos.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "row",
            h2 { "{title}" }
            div { class: "row-track videos",
                for v in videos {
                    {
                        let vv = v.clone();
                        rsx! {
                            button { key: "{s(&v, \"id\")}", class: "video-card", aria_label: "Play {s(&v, \"title\")}", onclick: move |_| playing.set(Some(vv.clone())),
                                span { class: "video-thumb",
                                    img { src: "{s(&v, \"thumbnail\")}", alt: "", loading: "lazy" }
                                    span { class: "play", aria_hidden: "true", "▶" }
                                }
                                span { class: "video-title", "{s(&v, \"title\")}" }
                                span { class: "muted small", "{s(&v, \"channel\")} · {video_ago(v[\"publishedAt\"].as_str())}" }
                            }
                        }
                    }
                }
            }
            if let Some(v) = playing.read().clone() {
                div { class: "lightbox", role: "dialog", aria_label: "{s(&v, \"title\")}", onclick: move |_| playing.set(None),
                    div { class: "lightbox-body", onclick: move |e| e.stop_propagation(),
                        div { class: "video-frame",
                            iframe {
                                src: "https://www.youtube-nocookie.com/embed/{s(&v, \"id\")}?autoplay=1&rel=0",
                                title: "{s(&v, \"title\")}",
                                allow: "autoplay; encrypted-media; picture-in-picture; fullscreen",
                                allowfullscreen: true,
                            }
                        }
                        div { class: "inline", style: "justify-content: space-between",
                            strong { "{s(&v, \"title\")}" }
                            span { class: "inline",
                                a { class: "button", href: "{s(&v, \"url\")}", target: "_blank", rel: "noreferrer", "Open on YouTube" }
                                button { autofocus: true, onclick: move |_| playing.set(None), "Close" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn video_ages_read_like_the_web_app() {
        assert_eq!(super::video_ago(None), "");
        assert_eq!(super::video_ago(Some("2001-03-04T10:00:00Z")), "4 Mar");
    }
}
