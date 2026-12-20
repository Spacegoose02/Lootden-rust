//! Installing the web app on phones and PCs (the TS app's public/sw.js, icons and
//! manifest.webmanifest from web/brand.ts): served by the server itself, so they work with any
//! web UI build. The service worker opens the last page shell offline and shows push
//! notifications; API calls are never cached.

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;

use crate::AppState;

const SW: &str = include_str!("../assets/pwa/sw.js");
const ICON_192: &[u8] = include_bytes!("../assets/pwa/icon-192.png");
const ICON_512: &[u8] = include_bytes!("../assets/pwa/icon-512.png");
const ICON_MASKABLE: &[u8] = include_bytes!("../assets/pwa/icon-maskable-512.png");
const TOUCH: &[u8] = include_bytes!("../assets/pwa/apple-touch-icon.png");

/// The web app manifest, with the raccoon's icons.
pub fn manifest() -> serde_json::Value {
    serde_json::json!({
        "name": "LootDen",
        "short_name": "LootDen",
        "description": "The family game library",
        "id": "/",
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "background_color": "#120c24",
        "theme_color": "#120c24",
        "icons": [
            { "src": "/icon-192.png", "sizes": "192x192", "type": "image/png" },
            { "src": "/icon-512.png", "sizes": "512x512", "type": "image/png" },
            { "src": "/icon-maskable-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" },
        ],
        "shortcuts": [
            { "name": "Library", "url": "/" },
            { "name": "Requests", "url": "/requests" },
            { "name": "Profile", "url": "/profile" },
        ],
    })
}

fn png(bytes: &'static [u8]) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    )
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/manifest.webmanifest",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/manifest+json")],
                    serde_json::to_string_pretty(&manifest()).unwrap_or_default(),
                )
            }),
        )
        // The worker must never be cached long, or a fixed version takes days to arrive.
        .route(
            "/sw.js",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                        (header::CACHE_CONTROL, "no-cache"),
                    ],
                    SW,
                )
            }),
        )
        .route("/icon-192.png", get(|| async { png(ICON_192) }))
        .route("/icon-512.png", get(|| async { png(ICON_512) }))
        .route("/icon-maskable-512.png", get(|| async { png(ICON_MASKABLE) }))
        .route("/apple-touch-icon.png", get(|| async { png(TOUCH) }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn ships_real_icons_and_a_manifest() {
        assert_eq!(&super::ICON_192[..4], b"\x89PNG");
        assert_eq!(super::manifest()["display"], "standalone");
        assert!(super::SW.contains("addEventListener(\"push\""));
    }
}
