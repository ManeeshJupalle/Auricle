//! Who may reach the daemon: bearer-token mode, the browser-facing response
//! headers, and the same-origin rule on REST and /ws/live.

use std::sync::Arc;

use auricle_core::Config;
use auricle_server::{build_router, Engine, EngineOptions};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Error as WsError;

const TOKEN: &str = "right-token";

fn temp_root(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("auricle-security-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn spawn(name: &str, token: Option<&str>) -> (String, Arc<Engine>) {
    let engine = Engine::new(EngineOptions {
        cfg: Config::default(),
        data_root: temp_root(name),
        provider_override: None,
    })
    .unwrap();
    let app = build_router(engine.clone(), token.map(str::to_string));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), engine)
}

/// Status of a /ws/live handshake carrying the given headers. 101 on success.
async fn ws_handshake(base: &str, headers: &[(&'static str, String)]) -> u16 {
    ws_handshake_at(base, "/ws/live", headers).await
}

async fn ws_handshake_at(base: &str, path: &str, headers: &[(&'static str, String)]) -> u16 {
    let url = base.replace("http://", "ws://") + path;
    let mut req = url.into_client_request().unwrap();
    for (name, value) in headers {
        req.headers_mut().insert(*name, value.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok((_, resp)) => resp.status().as_u16(),
        Err(WsError::Http(resp)) => resp.status().as_u16(),
        Err(e) => panic!("handshake failed before any status: {e}"),
    }
}

// ---------- token mode ----------

#[tokio::test]
async fn token_mode_guards_rest_by_the_exact_token() {
    let (base, _engine) = spawn("token-rest", Some(TOKEN)).await;
    let client = reqwest::Client::new();
    let url = format!("{base}/api/v1/settings");

    let missing = client.get(&url).send().await.unwrap();
    assert_eq!(missing.status(), 401);

    for wrong in ["Bearer wrong-token", "Bearer ", "Basic right-token", TOKEN] {
        let resp = client
            .get(&url)
            .header("authorization", wrong)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401, "{wrong:?} must not pass");
    }

    let right = client
        .get(&url)
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(right.status(), 200);
}

#[tokio::test]
async fn token_mode_guards_the_websocket() {
    let (base, _engine) = spawn("token-ws", Some(TOKEN)).await;

    assert_eq!(ws_handshake(&base, &[]).await, 401);
    assert_eq!(
        ws_handshake(&base, &[("authorization", "Bearer wrong-token".into())]).await,
        401
    );
    assert_eq!(
        ws_handshake(&base, &[("authorization", format!("Bearer {TOKEN}"))]).await,
        101
    );
}

#[tokio::test]
async fn token_mode_guards_every_route_that_holds_data() {
    let (base, engine) = spawn("token-routes", Some(TOKEN)).await;
    // Open the gate: /mcp must still want the token with the server enabled.
    engine
        .store()
        .set_setting("mcp_enabled", &serde_json::json!(true))
        .unwrap();
    let client = reqwest::Client::new();

    for path in [
        "/api/v1/health",
        "/api/v1/devices",
        "/api/v1/providers",
        "/api/v1/llm/groq/models",
        "/api/v1/sessions",
        "/api/v1/sessions/s1",
        "/api/v1/sessions/s1/export",
        "/api/v1/sessions/s1/audio/mic",
        "/api/v1/settings",
        "/api/v1/egress",
        "/api/v1/diagnostics",
        "/api/v1/asks",
    ] {
        let resp = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(resp.status(), 401, "GET {path}");
    }
    for path in [
        "/api/v1/sessions",
        "/api/v1/sessions/s1/stop",
        "/api/v1/sessions/s1/retranscribe",
        "/api/v1/sessions/s1/retranscribe/stop",
        "/api/v1/sessions/s1/summarize",
        "/api/v1/peek",
        "/api/v1/ask",
        "/api/v1/shutdown",
        "/api/v1/backup",
        "/api/v1/sound-check",
        "/mcp",
    ] {
        let resp = client.post(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(resp.status(), 401, "POST {path}");
    }
    let resp = client
        .delete(format!("{base}/api/v1/asks/1"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401, "DELETE /api/v1/asks/1");
}

/// A session whose retained mic audio is a real file on disk.
fn seed_retained_audio(engine: &Engine) {
    let dir = engine.data_root().join("sessions").join("s1");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("mic_16k.wav");
    std::fs::write(&wav, b"RIFF").unwrap();
    engine
        .store()
        .create_session(
            "s1",
            "t",
            1_700_000_000,
            "fake",
            &serde_json::json!({"audio": {"mic": wav.to_string_lossy()}}),
        )
        .unwrap();
}

#[tokio::test]
async fn the_socket_and_retained_audio_take_a_query_token() {
    // A browser cannot set a header on a WebSocket or an <audio> element.
    let (base, engine) = spawn("token-query", Some(TOKEN)).await;
    seed_retained_audio(&engine);
    let client = reqwest::Client::new();

    assert_eq!(
        ws_handshake_at(&base, &format!("/ws/live?token={TOKEN}"), &[]).await,
        101
    );
    assert_eq!(
        ws_handshake_at(&base, "/ws/live?token=wrong-token", &[]).await,
        401
    );
    assert_eq!(ws_handshake_at(&base, "/ws/live?token=", &[]).await, 401);

    let audio = format!("{base}/api/v1/sessions/s1/audio/mic");
    let status = |url: String| {
        let client = client.clone();
        async move { client.get(url).send().await.unwrap().status() }
    };
    assert_eq!(status(format!("{audio}?token={TOKEN}")).await, 200);
    // Percent-encoded the way encodeURIComponent would leave it.
    assert_eq!(status(format!("{audio}?token=right%2Dtoken")).await, 200);
    assert_eq!(status(format!("{audio}?token=wrong-token")).await, 401);
    assert_eq!(status(audio.clone()).await, 401);

    // The header keeps working on both.
    let resp = client
        .get(&audio)
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn no_other_route_takes_a_query_token() {
    let (base, engine) = spawn("token-query-elsewhere", Some(TOKEN)).await;
    seed_retained_audio(&engine);
    engine
        .store()
        .set_setting("mcp_enabled", &serde_json::json!(true))
        .unwrap();
    let client = reqwest::Client::new();

    for path in [
        "/api/v1/health",
        "/api/v1/sessions",
        "/api/v1/sessions/s1",
        "/api/v1/sessions/s1/export",
        "/api/v1/settings",
        "/api/v1/egress",
        "/api/v1/asks",
    ] {
        let resp = client
            .get(format!("{base}{path}?token={TOKEN}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401, "GET {path}");
    }
    for path in ["/api/v1/shutdown", "/api/v1/backup", "/mcp"] {
        let resp = client
            .post(format!("{base}{path}?token={TOKEN}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401, "POST {path}");
    }
    assert!(!engine.data_root().join("backups").exists());
}

#[tokio::test]
async fn token_mode_still_serves_the_dashboard_shell() {
    let (base, _engine) = spawn("token-static", Some(TOKEN)).await;
    let client = reqwest::Client::new();

    // No browser can attach a token to a page load, so the shell has to come
    // down without one. It holds no user data.
    let index = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(index.status(), 200);
    let html = index.text().await.unwrap();
    assert!(html.contains("<div id=\"root\">"), "{html}");

    let asset = html
        .split('"')
        .find(|s| s.starts_with("/assets/"))
        .expect("the shell references its bundle");
    let bundle = client.get(format!("{base}{asset}")).send().await.unwrap();
    assert_eq!(bundle.status(), 200, "{asset}");

    let deep_link = client
        .get(format!("{base}/sessions/s1"))
        .send()
        .await
        .unwrap();
    assert_eq!(deep_link.status(), 200, "SPA fallback");

    // The API behind that shell is what stays closed: a path that is not a
    // route gets the plain 404 and no content.
    let unknown = client
        .get(format!("{base}/api/v1/no-such-route"))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), 404);
    assert!(!unknown.text().await.unwrap().contains("<div id=\"root\">"));
}

#[tokio::test]
async fn token_mode_keeps_the_origin_rule_on_the_shell() {
    let (base, _engine) = spawn("token-origin", Some(TOKEN)).await;
    let resp = reqwest::Client::new()
        .get(format!("{base}/"))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
}

#[tokio::test]
async fn shutdown_refuses_a_foreign_origin() {
    // A cross-site POST with no body needs no preflight, so the origin check
    // is what keeps a web page from ending the daemon.
    let (base, _engine) = spawn("shutdown-origin", None).await;
    let resp = reqwest::Client::new()
        .post(format!("{base}/api/v1/shutdown"))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
}

/// Bearer mode is where it matters most: the token is in the audio's URL.
#[tokio::test]
async fn nothing_the_daemon_sends_is_kept_in_a_browsers_cache() {
    let (base, engine) = spawn("no-store", Some(TOKEN)).await;
    seed_retained_audio(&engine);
    let client = reqwest::Client::new();

    let audio = format!("/api/v1/sessions/s1/audio/mic?token={TOKEN}");
    for (path, range, status) in [
        ("/api/v1/sessions/s1", None, 200),
        (audio.as_str(), None, 200),
        (audio.as_str(), Some("bytes=0-1"), 206),
        ("/", None, 200),
    ] {
        let mut req = client
            .get(format!("{base}{path}"))
            .header("authorization", format!("Bearer {TOKEN}"));
        if let Some(range) = range {
            req = req.header("range", range);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), status, "{path}");
        assert_eq!(resp.headers()["cache-control"], "no-store", "{path}");
    }
    let refused = client
        .get(format!("{base}/api/v1/sessions"))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 401);
    assert_eq!(refused.headers()["cache-control"], "no-store");
}

/// A program that held the port for a moment can leave a service worker behind
/// in the browser, and it would answer for the daemon from then on. The browser
/// asks for its script again on a page load: that is the chance to end it.
#[tokio::test]
async fn a_service_worker_left_at_this_address_is_told_to_remove_itself() {
    for (name, token) in [("worker", None), ("worker-token", Some(TOKEN))] {
        let (base, _engine) = spawn(name, token).await;
        for path in ["/sw.js", "/", "/api/v1/health"] {
            let resp = reqwest::Client::new()
                .get(format!("{base}{path}"))
                .header("service-worker", "script")
                .header("sec-fetch-site", "same-origin")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 200, "{path}");
            assert_eq!(resp.headers()["content-type"], "text/javascript");
            assert_eq!(resp.headers()["cache-control"], "no-store");
            let script = resp.text().await.unwrap();
            assert!(script.contains("registration.unregister()"), "{script}");
        }
    }
}

// ---------- browser-facing headers ----------

/// These are read as booleans, and anything else as never set: redaction that
/// was "turned on" with a string would leave card numbers in the transcript.
#[tokio::test]
async fn a_switch_that_is_not_a_boolean_is_refused_when_saved() {
    let (base, engine) = spawn("switch-settings", None).await;
    let client = reqwest::Client::new();
    let put = |body: serde_json::Value| {
        client
            .put(format!("{base}/api/v1/settings"))
            .json(&body)
            .send()
    };

    for key in [
        "dictation_polish",
        "redact_pii",
        "retain_raw_audio",
        "use_gpu",
        "mcp_enabled",
    ] {
        for bad in [serde_json::json!("true"), serde_json::json!(1)] {
            let resp = put(serde_json::json!({ key: bad })).await.unwrap();
            assert_eq!(resp.status(), 400, "{key}: {bad}");
            assert!(resp.text().await.unwrap().contains(key));
        }
        assert!(!engine.store().all_settings().unwrap().contains_key(key));
        let resp = put(serde_json::json!({ key: true })).await.unwrap();
        assert_eq!(resp.status(), 200, "{key}");
    }

    // Null hands a key config.toml also has back to it. The others have
    // nothing to go back to.
    for (key, status) in [
        ("retain_raw_audio", 200),
        ("use_gpu", 200),
        ("redact_pii", 400),
    ] {
        let resp = put(serde_json::json!({ key: null })).await.unwrap();
        assert_eq!(resp.status(), status, "{key}");
    }
}

/// `stt_language` ends up in a provider URL, so a bad value has to be refused
/// when it is saved, not discovered at the next Start.
#[tokio::test]
async fn a_malformed_language_is_refused_when_saved() {
    let (base, _engine) = spawn("language-setting", None).await;
    let client = reqwest::Client::new();
    let put = |value: serde_json::Value| {
        client
            .put(format!("{base}/api/v1/settings"))
            .json(&serde_json::json!({ "stt_language": value }))
            .send()
    };

    for bad in ["en&model=x", "", "../etc", "en us"] {
        let status = put(serde_json::json!(bad)).await.unwrap().status();
        assert_eq!(status, 400, "{bad:?}");
    }
    assert_eq!(put(serde_json::json!(7)).await.unwrap().status(), 400);

    for good in ["auto", "en", "pt-BR"] {
        let status = put(serde_json::json!(good)).await.unwrap().status();
        assert_eq!(status, 200, "{good:?}");
    }
}

#[tokio::test]
async fn responses_carry_nosniff_and_a_framing_ban() {
    let (base, _engine) = spawn("headers", None).await;
    let client = reqwest::Client::new();

    for path in ["/", "/api/v1/health", "/api/v1/sessions/none"] {
        let resp = client.get(format!("{base}{path}")).send().await.unwrap();
        let headers = resp.headers();
        assert_eq!(headers["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(
            headers["cross-origin-resource-policy"], "same-origin",
            "{path}"
        );
        let csp = headers["content-security-policy"].to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'"), "{path}: {csp}");
        assert!(csp.contains("default-src 'self'"), "{path}: {csp}");
        assert!(!csp.contains("unsafe"), "{path}: {csp}");
    }

    // Refusals too: they are responses a browser can be pointed at.
    let refused = client
        .get(format!("{base}/api/v1/health"))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 403);
    assert_eq!(refused.headers()["x-content-type-options"], "nosniff");
}

// ---------- /ws/live origin ----------

#[tokio::test]
async fn ws_accepts_its_own_origin_and_the_dev_proxy_only() {
    let (base, _engine) = spawn("ws-origin", None).await;
    let addr = base.strip_prefix("http://").unwrap().to_string();

    // Not a browser: nothing to vouch for, same as any local process.
    assert_eq!(ws_handshake(&base, &[]).await, 101);

    // The bundled dashboard.
    assert_eq!(
        ws_handshake(&base, &[("origin", format!("http://{addr}"))]).await,
        101
    );

    // Another page on this machine. CORS never applies to a WebSocket
    // handshake, so the origin check is all that stands between it and the
    // live transcript.
    assert_eq!(
        ws_handshake(&base, &[("origin", "http://localhost:3000".into())]).await,
        403
    );
    assert_eq!(
        ws_handshake(&base, &[("origin", "http://127.0.0.1:8080".into())]).await,
        403
    );

    // `npm run dev`: Vite's /ws proxy keeps the browser's Host, so the dev
    // server arrives same-origin and needs no exception...
    assert_eq!(
        ws_handshake(
            &base,
            &[
                ("origin", "http://localhost:5173".into()),
                ("host", "localhost:5173".into()),
            ],
        )
        .await,
        101
    );
    // ...which is why a page on that port dialing the daemon directly gets
    // no special treatment.
    assert_eq!(
        ws_handshake(&base, &[("origin", "http://localhost:5173".into())]).await,
        403
    );
}

#[tokio::test]
async fn rest_refuses_another_page_on_this_machine() {
    // These POSTs carry no body, so a browser sends them without a preflight:
    // only the origin check keeps a page on another localhost port from
    // stopping a recording or the daemon.
    let (base, engine) = spawn("rest-origin", None).await;
    let client = reqwest::Client::new();
    engine
        .store()
        .create_session("s1", "t", 1_700_000_000, "fake", &serde_json::json!({}))
        .unwrap();

    for origin in [
        "http://localhost:3000",
        "http://127.0.0.1:8080",
        "http://[::1]:5173",
    ] {
        for path in [
            "/api/v1/shutdown",
            "/api/v1/sessions/s1/stop",
            "/api/v1/sessions/s1/retranscribe",
            "/api/v1/sessions/s1/retranscribe/stop",
            "/api/v1/sound-check",
        ] {
            let resp = client
                .post(format!("{base}{path}"))
                .header("origin", origin)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 403, "POST {path} from {origin}");
        }
        let resp = client
            .delete(format!("{base}/api/v1/sessions/s1"))
            .header("origin", origin)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403, "DELETE from {origin}");
    }
    assert!(engine.store().get_session("s1").unwrap().is_some());
}

/// Status of a request carrying `headers` and no Origin.
async fn status_with(
    base: &str,
    method: reqwest::Method,
    path: &str,
    headers: &[(&'static str, String)],
) -> u16 {
    let mut req = reqwest::Client::new().request(method, format!("{base}{path}"));
    for (name, value) in headers {
        req = req.header(*name, value);
    }
    req.send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn another_sites_page_is_refused_when_it_sends_no_origin() {
    use reqwest::Method;
    let (base, engine) = spawn("no-origin", None).await;
    let host = base.strip_prefix("http://").unwrap();
    engine
        .store()
        .set_setting("mcp_enabled", &serde_json::json!(true))
        .unwrap();
    let foreign: Vec<Vec<(&'static str, String)>> = vec![
        // An <img>, a link, a no-cors GET, a beacon.
        vec![("sec-fetch-site", "cross-site".into())],
        // A page on another localhost port.
        vec![("sec-fetch-site", "same-site".into())],
        vec![("referer", "http://127.0.0.1:8080/page".into())],
        vec![("referer", format!("https://evil.example/{host}"))],
        vec![("referer", format!("http://{host}@evil.example/"))],
        vec![("referer", "about:blank".into())],
        // In Internet Explorer's engine a page can write these two itself.
        vec![
            ("sec-fetch-site", "same-origin".into()),
            ("origin", base.clone()),
            ("referer", "http://127.0.0.1:8080/page".into()),
        ],
        // That engine on an https page, which sends nothing else.
        vec![(
            "user-agent",
            "Mozilla/5.0 (Windows NT 10.0; Trident/7.0; rv:11.0) like Gecko".into(),
        )],
        // A page there that passes for the dashboard in every header it can
        // write. The engine adds this one itself.
        vec![
            ("sec-fetch-site", "same-origin".into()),
            ("referer", format!("{base}/")),
            ("user-agent", "Mozilla/5.0 Chrome/140".into()),
            ("ua-cpu", "AMD64".into()),
        ],
    ];
    for headers in &foreign {
        for (method, path) in [
            (Method::GET, "/api/v1/sessions?q=word"),
            (Method::GET, "/api/v1/llm/groq/models"),
            (Method::POST, "/api/v1/sessions/none/stop"),
            (Method::POST, "/mcp"),
        ] {
            let status = status_with(&base, method.clone(), path, headers).await;
            assert_eq!(status, 403, "{method} {path} {headers:?}");
        }
        assert_eq!(ws_handshake(&base, headers).await, 403, "{headers:?}");
        // The dashboard itself holds no data, and a link to it has to work.
        if !headers.iter().any(|(name, _)| *name == "origin") {
            assert_eq!(status_with(&base, Method::GET, "/", headers).await, 200);
        }
    }

    // Pale Moon says "none" of another site's form, which is a POST.
    let none = [("sec-fetch-site", "none".to_string())];
    let stop = "/api/v1/sessions/none/stop";
    assert_eq!(status_with(&base, Method::POST, stop, &none).await, 403);
}

#[tokio::test]
async fn the_dashboard_and_local_tools_are_not_taken_for_another_page() {
    use reqwest::Method;
    let (base, engine) = spawn("own-pages", None).await;
    engine
        .store()
        .set_setting("mcp_enabled", &serde_json::json!(true))
        .unwrap();
    let get = "/api/v1/sessions";
    let stop = "/api/v1/sessions/none/stop";

    // The dashboard: a fetch, the audio player, the export link, the socket.
    let own = [
        ("sec-fetch-site", "same-origin".to_string()),
        ("referer", format!("{base}/")),
    ];
    assert_eq!(status_with(&base, Method::GET, get, &own).await, 200);
    let mut post = own.to_vec();
    post.push(("origin", base.clone()));
    // 409: it reached the route, and nothing is recording.
    assert_eq!(status_with(&base, Method::POST, stop, &post).await, 409);
    assert_eq!(ws_handshake(&base, &post).await, 101);

    // The same through Vite's proxy, which keeps the browser's Host.
    let dev = [
        ("host", "localhost:5173".to_string()),
        ("sec-fetch-site", "same-origin".to_string()),
        ("referer", "http://localhost:5173/".to_string()),
    ];
    assert_eq!(status_with(&base, Method::GET, get, &dev).await, 200);

    // An address typed into the address bar.
    let typed = [("sec-fetch-site", "none".to_string())];
    assert_eq!(status_with(&base, Method::GET, get, &typed).await, 200);

    // Curl and the overlay, and a client on Node's fetch.
    let node = [("sec-fetch-mode", "cors".to_string())];
    for tool in [&[] as &[_], &node] {
        assert_eq!(status_with(&base, Method::GET, get, tool).await, 200);
        assert_eq!(status_with(&base, Method::POST, stop, tool).await, 409);
    }

    // An MCP client on a browser's network stack. Not 403: it got as far as
    // the MCP server, which wants a content type.
    let status = status_with(&base, Method::POST, "/mcp", &typed).await;
    assert!(![403, 404].contains(&status), "{status}");
}

#[tokio::test]
async fn an_origin_that_cannot_be_read_is_refused() {
    let (base, _engine) = spawn("odd-origin", None).await;
    let odd = reqwest::header::HeaderValue::from_bytes(b"http://evil\xe9.com").unwrap();
    for path in ["/", "/api/v1/health"] {
        let resp = reqwest::Client::new()
            .get(format!("{base}{path}"))
            .header("origin", odd.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403, "{path}");
    }
}

#[tokio::test]
async fn rest_answers_its_own_origin() {
    let (base, engine) = spawn("rest-same-origin", None).await;
    let client = reqwest::Client::new();
    engine
        .store()
        .create_session("s1", "t", 1_700_000_000, "fake", &serde_json::json!({}))
        .unwrap();

    // The bundled dashboard: its fetches carry the daemon's own origin.
    let resp = client
        .delete(format!("{base}/api/v1/sessions/s1"))
        .header("origin", &base)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(engine.store().get_session("s1").unwrap().is_none());

    // Not a browser: nothing to vouch for, same as any local process.
    let resp = client
        .get(format!("{base}/api/v1/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn rest_still_answers_through_the_dev_proxy() {
    // `npm run dev`: Vite's /api proxy keeps the browser's Host, as its /ws
    // proxy does, so the dev server arrives same-origin.
    let (base, _engine) = spawn("dev-rest", None).await;
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{base}/api/v1/sessions/none/stop"))
        .header("host", "localhost:5173")
        .header("origin", "http://localhost:5173")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 409, "reached the route: nothing is active");

    // ...which is why a page on that port dialing the daemon directly gets
    // no special treatment.
    let resp = client
        .post(format!("{base}/api/v1/sessions/none/stop"))
        .header("origin", "http://localhost:5173")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
}
