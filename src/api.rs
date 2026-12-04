//! The JSON API, its request guard (auth header, CSRF and CORS), and the
//! embedded PWA.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use serde_json::json;
use tokio::task::JoinSet;

use crate::assets;
use crate::config::{normalize_origin, Config};
use crate::fleet::{Action, Fleet, Machine, Status, WokeFrom};
use crate::images::{self, Images, MachineImages};

/// Custom header every mutation must carry. Browsers can't send it cross-origin
/// without a CORS preflight, which only allowed origins pass.
pub const CSRF_HEADER: &str = "x-wake-web";
/// Covers wake's reachability probe plus the uptime query over SSH.
const STATUS_TIMEOUT: Duration = Duration::from_secs(6);

pub struct AppState {
    pub fleet: Arc<dyn Fleet>,
    pub instance: String,
    pub fallback_url: Option<String>,
    pub allowed_origins: HashSet<String>,
    pub require_remote_user: bool,
    pub user_header: String,
    pub images: Images,
    actions: Mutex<HashMap<String, Tracked>>,
}

#[derive(Default)]
struct Tracked {
    pending: Option<Action>,
    last: Option<ActionResult>,
}

#[derive(Clone, Serialize)]
struct ActionResult {
    action: Action,
    ok: bool,
    message: String,
    /// Unix seconds.
    at: u64,
}

impl AppState {
    pub fn new(config: &Config, fleet: Arc<dyn Fleet>) -> Self {
        Self {
            fleet,
            instance: config.instance_name(),
            fallback_url: config
                .fallback_url
                .as_deref()
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty()),
            allowed_origins: config.normalized_origins().into_iter().collect(),
            require_remote_user: config.require_remote_user,
            user_header: config.user_header.clone(),
            images: Images::new(config.icons_dir.clone()),
            actions: Mutex::default(),
        }
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/config", get(app_config))
        .route("/machines", get(machines))
        .route("/machines/{id}/{action}", post(act))
        .fallback(|| async { error(StatusCode::NOT_FOUND, "no such endpoint") })
        .layer(middleware::from_fn_with_state(state.clone(), guard));
    Router::new()
        .nest("/api", api)
        .route("/images/{name}", get(images::serve))
        .fallback(assets::serve)
        .with_state(state)
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether the request's Origin is this host itself (proxies keep Host).
fn same_origin(origin: &str, headers: &HeaderMap) -> bool {
    let Some((_, authority)) = origin.split_once("://") else {
        return false;
    };
    ["x-forwarded-host", "host"].iter().any(|name| {
        headers
            .get(*name)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|host| host.eq_ignore_ascii_case(authority))
    })
}

async fn guard(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(normalize_origin);
    let cross_allowed = origin
        .as_deref()
        .filter(|o| !same_origin(o, headers))
        .filter(|o| state.allowed_origins.contains(*o));
    let foreign = origin
        .as_deref()
        .is_some_and(|o| !same_origin(o, headers) && cross_allowed.is_none());

    // Preflights carry no credentials or identity headers; answer them before auth.
    if request.method() == Method::OPTIONS {
        let Some(origin) = cross_allowed else {
            return error(StatusCode::FORBIDDEN, "origin not allowed");
        };
        let mut response = StatusCode::NO_CONTENT.into_response();
        let h = response.headers_mut();
        cors_headers(h, origin);
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST"),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("content-type, x-wake-web"),
        );
        h.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        if headers.contains_key("access-control-request-private-network") {
            h.insert(
                "access-control-allow-private-network",
                HeaderValue::from_static("true"),
            );
        }
        return response;
    }

    let cors_origin = cross_allowed.map(str::to_owned);
    let respond = |mut response: Response| {
        if let Some(origin) = &cors_origin {
            cors_headers(response.headers_mut(), origin);
        }
        response
    };

    if foreign {
        return error(StatusCode::FORBIDDEN, "origin not allowed");
    }

    let user = headers
        .get(state.user_header.as_str())
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_owned);
    let is_health = request.uri().path() == "/health";
    if state.require_remote_user && user.is_none() && !is_health {
        return respond(error(StatusCode::UNAUTHORIZED, "not signed in"));
    }

    if request.method() == Method::POST {
        let json_body = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.starts_with("application/json"));
        if !json_body || !headers.contains_key(CSRF_HEADER) {
            return respond(error(
                StatusCode::FORBIDDEN,
                "mutations need a JSON body and the X-Wake-Web header",
            ));
        }
        tracing::info!(
            user = user.as_deref().unwrap_or("-"),
            path = %request.uri().path(),
            "action requested"
        );
    }

    respond(next.run(request).await)
}

fn cors_headers(headers: &mut HeaderMap, origin: &str) {
    if let Ok(value) = HeaderValue::from_str(origin) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
    }
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
}

async fn health(State(state): State<Arc<AppState>>) -> Response {
    Json(json!({
        "ok": true,
        "instance": state.instance,
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .into_response()
}

async fn app_config(State(state): State<Arc<AppState>>) -> Response {
    Json(json!({
        "instance": state.instance,
        "fallback_url": state.fallback_url,
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .into_response()
}

#[derive(Serialize)]
struct MachineView {
    #[serde(flatten)]
    machine: Machine,
    /// `null` when the probe didn't finish in time.
    awake: Option<bool>,
    /// Seconds since the latest boot or resume from sleep.
    awake_secs: Option<u64>,
    /// Seconds since boot.
    uptime_secs: Option<u64>,
    woke_from: Option<WokeFrom>,
    pending: Option<Action>,
    last_result: Option<ActionResult>,
    images: MachineImages,
}

async fn machines(State(state): State<Arc<AppState>>) -> Response {
    let fleet = state.fleet.clone();
    let list = fleet.machines();
    // Snapshot actions before probing, so a reported result is never newer than the status.
    let actions: HashMap<String, (Option<Action>, Option<ActionResult>)> = state
        .actions
        .lock()
        .unwrap()
        .iter()
        .map(|(id, t)| (id.clone(), (t.pending, t.last.clone())))
        .collect();
    let mut probes = JoinSet::new();
    for m in &list {
        let fleet = fleet.clone();
        let id = m.id.clone();
        probes.spawn_blocking(move || {
            let status = fleet.status(&id);
            (id, status)
        });
    }
    let mut statuses = HashMap::new();
    let _ = tokio::time::timeout(STATUS_TIMEOUT, async {
        while let Some(joined) = probes.join_next().await {
            if let Ok((id, status)) = joined {
                statuses.insert(id, status);
            }
        }
    })
    .await;

    let mut list: Vec<(usize, Machine)> = list.into_iter().enumerate().collect();
    list.sort_by_cached_key(|(position, m)| {
        display_order(*position, statuses.get(&m.id), m.is_self)
    });
    let views: Vec<MachineView> = list
        .into_iter()
        .map(|(_, machine)| {
            let status = statuses.get(&machine.id);
            let uptime = status.and_then(|s| s.uptime);
            let tracked = actions.get(&machine.id);
            MachineView {
                awake: status.map(|s| s.awake || machine.is_self),
                awake_secs: uptime.map(|u| u.awake.as_secs()),
                uptime_secs: uptime.map(|u| u.total.as_secs()),
                woke_from: uptime.and_then(|u| u.woke_from),
                pending: tracked.and_then(|t| t.0),
                last_result: tracked.and_then(|t| t.1.clone()),
                images: state.images.for_machine(&machine.id),
                machine,
            }
        })
        .collect();
    Json(json!({ "instance": state.instance, "machines": views })).into_response()
}

/// The order `wake status` lists machines in: awake ones first, longest awake
/// first (unknown awake time counts as zero), ties to the quicker answer, then
/// wake's preset order.
fn display_order(
    position: usize,
    status: Option<&Status>,
    is_self: bool,
) -> (bool, Reverse<Duration>, Duration, usize) {
    let awake = status.is_some_and(|s| s.awake || is_self);
    let awake_for = status
        .and_then(|s| s.uptime)
        .map_or(Duration::ZERO, |u| u.awake);
    let latency = status.and_then(|s| s.latency).unwrap_or(Duration::MAX);
    (!awake, Reverse(awake_for), latency, position)
}

async fn act(
    State(state): State<Arc<AppState>>,
    Path((id, action)): Path<(String, String)>,
) -> Response {
    let action = match action.as_str() {
        "wake" => Action::Wake,
        "sleep" => Action::Sleep,
        _ => return error(StatusCode::NOT_FOUND, "unknown action"),
    };
    let Some(machine) = state.fleet.machines().into_iter().find(|m| m.id == id) else {
        return error(StatusCode::NOT_FOUND, "no such machine");
    };
    let supported = match action {
        Action::Wake => machine.can_wake,
        Action::Sleep => machine.can_sleep && !machine.is_self,
    };
    if !supported {
        return error(
            StatusCode::CONFLICT,
            &format!(
                "{} can't be put to {} from here",
                machine.name,
                action.verb()
            ),
        );
    }
    {
        let mut actions = state.actions.lock().unwrap();
        let tracked = actions.entry(id.clone()).or_default();
        if let Some(pending) = tracked.pending {
            return error(
                StatusCode::CONFLICT,
                &format!("already trying to {} {}", pending.verb(), machine.name),
            );
        }
        tracked.pending = Some(action);
    }

    let task_state = state.clone();
    tokio::spawn(async move {
        let fleet = task_state.fleet.clone();
        let target = id.clone();
        let result = tokio::task::spawn_blocking(move || fleet.run(&target, action))
            .await
            .unwrap_or_else(|e| Err(format!("internal error: {e}")));
        match &result {
            Ok(message) => tracing::info!(machine = %id, action = action.verb(), "{message}"),
            Err(message) => tracing::warn!(machine = %id, action = action.verb(), "{message}"),
        }
        let mut actions = task_state.actions.lock().unwrap();
        let tracked = actions.entry(id).or_default();
        tracked.pending = None;
        tracked.last = Some(ActionResult {
            action,
            ok: result.is_ok(),
            message: result.unwrap_or_else(|e| e),
            at: now_secs(),
        });
    });

    (
        StatusCode::ACCEPTED,
        Json(json!({ "accepted": true, "action": action })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::DemoFleet;
    use axum::body::Body;
    use clap::Parser;
    use tower::ServiceExt;

    fn app(args: &[&str]) -> Router {
        let config = Config::parse_from(
            ["wake-web", "--instance", "calcifer"]
                .iter()
                .chain(args)
                .copied(),
        );
        let fleet = Arc::new(DemoFleet::new("calcifer", Duration::ZERO));
        router(Arc::new(AppState::new(&config, fleet)))
    }

    fn post(uri: &str) -> axum::http::request::Builder {
        axum::http::Request::post(uri)
            .header("host", "wake.example.com")
            .header("content-type", "application/json")
            .header(CSRF_HEADER, "1")
    }

    async fn send(
        app: &Router,
        request: axum::http::Request<Body>,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, headers, body)
    }

    #[tokio::test]
    async fn lists_machines_with_status() {
        let app = app(&[]);
        let (status, _, body) = send(
            &app,
            axum::http::Request::get("/api/machines")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["instance"], "calcifer");
        let machines = body["machines"].as_array().unwrap();
        let calcifer = machines.iter().find(|m| m["id"] == "calcifer").unwrap();
        assert_eq!(calcifer["awake"], true);
        assert_eq!(calcifer["is_self"], true);
        assert!(calcifer["uptime_secs"].as_u64().unwrap() > 86_000);
        assert_eq!(calcifer["awake_secs"], calcifer["uptime_secs"]);
        assert_eq!(calcifer["woke_from"], "boot");
        let no_face = machines.iter().find(|m| m["id"] == "no-face").unwrap();
        assert_eq!(no_face["woke_from"], "resume");
        assert!(no_face["awake_secs"].as_u64().unwrap() < no_face["uptime_secs"].as_u64().unwrap());
        let totoro = machines.iter().find(|m| m["id"] == "totoro").unwrap();
        assert_eq!(totoro["awake"], false);
        let ids: Vec<_> = machines.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["calcifer", "no-face", "totoro", "jiji"]);
    }

    #[test]
    fn orders_like_wake_status() {
        use crate::fleet::Uptime;
        let ms = Duration::from_millis;
        let status = |awake_hours: Option<u64>, latency: u64| Status {
            awake: true,
            latency: Some(ms(latency)),
            uptime: awake_hours.map(|h| Uptime {
                total: Duration::from_secs(h * 3_600),
                awake: Duration::from_secs(h * 3_600),
                woke_from: Some(WokeFrom::Boot),
            }),
        };
        let asleep = Status {
            awake: false,
            latency: None,
            uptime: None,
        };
        let rows = [
            (Some(asleep), false),
            (Some(status(None, 1)), false),
            (Some(status(Some(2), 9)), false),
            (None, true),
            (Some(status(Some(2), 4)), false),
            (Some(status(Some(30), 50)), false),
            (Some(asleep), false),
        ];
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|&i| display_order(i, rows[i].0.as_ref(), rows[i].1));
        assert_eq!(order, [5, 4, 2, 1, 0, 3, 6]);
    }

    #[tokio::test]
    async fn serves_machine_pictures_from_the_icons_dir() {
        let dir = std::env::temp_dir().join(format!("wake-web-api-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("totoro.png"), b"\x89PNG").unwrap();
        std::fs::write(dir.join("secret.txt"), b"no").unwrap();
        let app = app(&["--icons-dir", dir.to_str().unwrap()]);

        let (_, _, body) = send(
            &app,
            axum::http::Request::get("/api/machines")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let machines = body["machines"].as_array().unwrap();
        let totoro = machines.iter().find(|m| m["id"] == "totoro").unwrap();
        let url = totoro["images"]["awake"].as_str().unwrap();
        assert!(url.starts_with("/images/totoro.png?v="));
        assert!(totoro["images"]["asleep"].is_null());
        let jiji = machines.iter().find(|m| m["id"] == "jiji").unwrap();
        assert!(jiji["images"]["awake"].is_null());

        let get = |uri: &str| axum::http::Request::get(uri).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(get(url)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
        for bad in [
            "/images/secret.txt",
            "/images/..%2Fsecret.txt",
            "/images/jiji.png",
        ] {
            let response = app.clone().oneshot(get(bad)).await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{bad}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn wakes_in_the_background_and_reports_the_result() {
        let app = app(&[]);
        let (status, _, _) = send(
            &app,
            post("/api/machines/totoro/wake")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        for _ in 0..500 {
            let (_, _, body) = send(
                &app,
                axum::http::Request::get("/api/machines")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            let totoro = body["machines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"] == "totoro")
                .unwrap()
                .clone();
            if totoro["last_result"]["ok"] == true {
                assert_eq!(totoro["awake"], true);
                assert_eq!(totoro["pending"], serde_json::Value::Null);
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("wake never finished");
    }

    #[tokio::test]
    async fn mutations_need_the_csrf_header_and_json() {
        let app = app(&[]);
        let request = axum::http::Request::post("/api/machines/totoro/wake")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        assert_eq!(send(&app, request).await.0, StatusCode::FORBIDDEN);
        let request = axum::http::Request::post("/api/machines/totoro/wake")
            .header("content-type", "application/x-www-form-urlencoded")
            .header(CSRF_HEADER, "1")
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&app, request).await.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn refuses_unsupported_and_unknown_actions() {
        let app = app(&[]);
        for (uri, want) in [
            ("/api/machines/calcifer/sleep", StatusCode::CONFLICT),
            ("/api/machines/no-face/sleep", StatusCode::CONFLICT),
            ("/api/machines/toaster/wake", StatusCode::NOT_FOUND),
            ("/api/machines/totoro/explode", StatusCode::NOT_FOUND),
        ] {
            let (status, _, _) = send(&app, post(uri).body(Body::from("{}")).unwrap()).await;
            assert_eq!(status, want, "{uri}");
        }
    }

    #[tokio::test]
    async fn requires_the_proxy_user_header_when_configured() {
        let app = app(&[
            "--require-remote-user",
            "--user-header",
            "Tailscale-User-Login",
        ]);
        let get = |user: Option<&str>| {
            let mut b = axum::http::Request::get("/api/machines");
            if let Some(user) = user {
                b = b.header("tailscale-user-login", user);
            }
            b.body(Body::empty()).unwrap()
        };
        assert_eq!(send(&app, get(None)).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(send(&app, get(Some(""))).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            send(&app, get(Some("dante@example.com"))).await.0,
            StatusCode::OK
        );
        let health = axum::http::Request::get("/api/health")
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&app, health).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn cors_allows_only_the_configured_origin() {
        let app = app(&[
            "--allowed-origin",
            "https://Wake.Example.com/",
            "--require-remote-user",
            "--user-header",
            "Tailscale-User-Login",
        ]);
        let preflight = |origin: &str| {
            axum::http::Request::options("/api/machines/totoro/wake")
                .header("host", "no-face.tailnet.ts.net")
                .header("origin", origin)
                .header("access-control-request-method", "POST")
                .header("access-control-request-headers", "content-type,x-wake-web")
                .body(Body::empty())
                .unwrap()
        };
        let (status, headers, _) = send(&app, preflight("https://wake.example.com")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(
            headers["access-control-allow-origin"],
            "https://wake.example.com"
        );
        assert!(headers["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .contains("x-wake-web"));
        assert_eq!(
            send(&app, preflight("https://evil.example")).await.0,
            StatusCode::FORBIDDEN
        );

        let cross_post = |origin: &str| {
            axum::http::Request::post("/api/machines/totoro/wake")
                .header("host", "no-face.tailnet.ts.net")
                .header("origin", origin)
                .header("tailscale-user-login", "dante@example.com")
                .header("content-type", "application/json")
                .header(CSRF_HEADER, "1")
                .body(Body::from("{}"))
                .unwrap()
        };
        let (status, headers, _) = send(&app, cross_post("https://wake.example.com")).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(
            headers["access-control-allow-origin"],
            "https://wake.example.com"
        );
        assert_eq!(
            send(&app, cross_post("https://evil.example")).await.0,
            StatusCode::FORBIDDEN
        );

        // Same-origin requests need no allow-list entry.
        let (status, headers, _) = send(&app, cross_post("https://no-face.tailnet.ts.net")).await;
        assert_eq!(status, StatusCode::CONFLICT); // Already waking from the request above.
        assert!(!headers.contains_key("access-control-allow-origin"));
    }

    #[tokio::test]
    async fn serves_the_pwa_and_config() {
        let app = app(&["--fallback-url", "https://no-face.tailnet.ts.net/"]);
        let (status, _, body) = send(
            &app,
            axum::http::Request::get("/api/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["fallback_url"], "https://no-face.tailnet.ts.net");
        for path in [
            "/",
            "/app.js",
            "/reorder.js",
            "/snapshot.js",
            "/sw.js",
            "/manifest.webmanifest",
            "/icons/apple-touch-icon.png",
        ] {
            let response = app
                .clone()
                .oneshot(axum::http::Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }
        let (status, _, _) = send(
            &app,
            axum::http::Request::get("/nope")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
