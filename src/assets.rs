//! The PWA, compiled into the binary so one file is the whole deployment.

use std::sync::OnceLock;

use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

use crate::icon;

struct Asset {
    path: &'static str,
    content_type: &'static str,
    body: &'static [u8],
}

const ASSETS: &[Asset] = &[
    Asset {
        path: "/index.html",
        content_type: "text/html; charset=utf-8",
        body: include_bytes!("../web/index.html"),
    },
    Asset {
        path: "/app.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_bytes!("../web/app.js"),
    },
    Asset {
        path: "/reorder.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_bytes!("../web/reorder.js"),
    },
    Asset {
        path: "/snapshot.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_bytes!("../web/snapshot.js"),
    },
    Asset {
        path: "/styles.css",
        content_type: "text/css; charset=utf-8",
        body: include_bytes!("../web/styles.css"),
    },
    Asset {
        path: "/manifest.webmanifest",
        content_type: "application/manifest+json",
        body: include_bytes!("../web/manifest.webmanifest"),
    },
    Asset {
        path: "/icons/icon.svg",
        content_type: "image/svg+xml",
        body: include_bytes!("../web/icon.svg"),
    },
];

const SW: &str = include_str!("../web/sw.js");

/// PNG icons iOS needs for the home screen, drawn at startup.
fn png(size: u32) -> &'static [u8] {
    static ICONS: OnceLock<[Vec<u8>; 3]> = OnceLock::new();
    let icons = ICONS.get_or_init(|| [icon::png(180), icon::png(192), icon::png(512)]);
    match size {
        180 => &icons[0],
        192 => &icons[1],
        _ => &icons[2],
    }
}

fn sw() -> &'static str {
    static BODY: OnceLock<String> = OnceLock::new();
    BODY.get_or_init(|| SW.replace("__VERSION__", env!("CARGO_PKG_VERSION")))
}

pub async fn serve(uri: Uri) -> Response {
    let path = match uri.path() {
        "/" => "/index.html",
        p => p,
    };
    // Revalidate everything: the service worker is what keeps the app usable offline.
    let no_cache = (header::CACHE_CONTROL, "no-cache");
    let (content_type, body): (&str, &[u8]) = match path {
        "/sw.js" => ("text/javascript; charset=utf-8", sw().as_bytes()),
        "/icons/apple-touch-icon.png" => ("image/png", png(180)),
        "/icons/icon-192.png" => ("image/png", png(192)),
        "/icons/icon-512.png" => ("image/png", png(512)),
        _ => match ASSETS.iter().find(|a| a.path == path) {
            Some(asset) => (asset.content_type, asset.body),
            None => return (StatusCode::NOT_FOUND, "not found").into_response(),
        },
    };
    ([(header::CONTENT_TYPE, content_type), no_cache], body).into_response()
}
