//! Per-machine pictures supplied by the operator at runtime (`--icons-dir`).
//!
//! The directory holds `<id>.<ext>` for an awake machine and, optionally,
//! `<id>-asleep.<ext>` for an asleep one, where `<ext>` is png, webp, jpg,
//! jpeg or gif. Nothing is bundled: machines without a file keep the built-in
//! icon.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use axum::extract::{Path as UrlPath, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use std::sync::Arc;

use crate::api::AppState;

const EXTENSIONS: &[(&str, &str)] = &[
    ("webp", "image/webp"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
];

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct MachineImages {
    /// URL of the awake picture, relative to the server root.
    pub awake: Option<String>,
    /// URL of the asleep picture; the app greys out `awake` when this is missing.
    pub asleep: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Images {
    dir: Option<PathBuf>,
}

impl Images {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir }
    }

    /// Looks the pictures up on every call so files can be added without a restart.
    pub fn for_machine(&self, id: &str) -> MachineImages {
        let Some(dir) = &self.dir else {
            return MachineImages::default();
        };
        if !valid_stem(id) {
            return MachineImages::default();
        }
        MachineImages {
            awake: find(dir, id),
            asleep: find(dir, &format!("{id}-asleep")),
        }
    }

    fn file(&self, name: &str) -> Option<(PathBuf, &'static str)> {
        let dir = self.dir.as_ref()?;
        let (stem, ext) = name.rsplit_once('.')?;
        if !valid_stem(stem) {
            return None;
        }
        let (_, content_type) = EXTENSIONS.iter().find(|(e, _)| *e == ext)?;
        let path = dir.join(name);
        path.is_file().then_some((path, *content_type))
    }
}

/// Machine ids are lowercase words joined by hyphens; anything else could escape the directory.
fn valid_stem(stem: &str) -> bool {
    !stem.is_empty()
        && stem.len() <= 64
        && stem
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// URL of the first `<stem>.<ext>` in the directory, versioned by mtime and size
/// so the service worker's cache picks up replaced files.
fn find(dir: &Path, stem: &str) -> Option<String> {
    EXTENSIONS.iter().find_map(|(ext, _)| {
        let name = format!("{stem}.{ext}");
        let meta = std::fs::metadata(dir.join(&name)).ok()?;
        if !meta.is_file() {
            return None;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        Some(format!("/images/{name}?v={mtime:x}-{:x}", meta.len()))
    })
}

pub async fn serve(State(state): State<Arc<AppState>>, UrlPath(name): UrlPath<String>) -> Response {
    let Some((path, content_type)) = state.images.file(&name) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    match tokio::task::spawn_blocking(move || std::fs::read(path)).await {
        Ok(Ok(body)) => (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "public, max-age=86400"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                // Lets the app on the primary origin draw the fallback's pictures.
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            ],
            body,
        )
            .into_response(),
        _ => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_awake_and_optional_asleep_pictures() {
        let dir = std::env::temp_dir().join(format!("wake-web-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("totoro.png"), b"png").unwrap();
        std::fs::write(dir.join("totoro-asleep.webp"), b"webp").unwrap();
        std::fs::write(dir.join("no-face.jpg"), b"jpg").unwrap();
        let images = Images::new(Some(dir.clone()));

        let totoro = images.for_machine("totoro");
        assert!(totoro.awake.unwrap().starts_with("/images/totoro.png?v="));
        assert!(totoro
            .asleep
            .unwrap()
            .starts_with("/images/totoro-asleep.webp?v="));
        let no_face = images.for_machine("no-face");
        assert!(no_face.awake.is_some());
        assert_eq!(no_face.asleep, None);
        assert_eq!(images.for_machine("jiji"), MachineImages::default());

        assert!(images.file("totoro.png").is_some());
        assert!(images.file("../totoro.png").is_none());
        assert!(images.file("Totoro.png").is_none());
        assert!(images.file("totoro.svg").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
