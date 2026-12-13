//! The node's dashboard over HTTP: setting the password with the setup code,
//! signing in and out, the API behind the session, and the files it serves.

use std::path::Path;
use std::sync::Arc;

use mesh_core::PieceId;
use mesh_core::protocol::{ChallengeRequest, challenge_path, lease_path, piece_path};
use mesh_core::sign_in::KdfParams;
use mesh_node::dashboard_api::{
    ACCOUNT_SYNC_ROUTE, ACTIVITY_ROUTE, AccountSync, ActivityCounts, ApiError, EARNINGS_ROUTE,
    EstimatedReturns, LOGIN_ROUTE, LOGOUT_ROUTE, LoginRequest, NodeActivity, NodeStatus,
    OperatorSettings, RETURNS_ROUTE, SESSION_ROUTE, SETTINGS_ROUTE, SETUP_ROUTE, STATUS_ROUTE,
    SessionStatus, SettingsUpdate, SetupRequest,
};
use mesh_node::{DashboardSettings, NodeData, NodeSettings, OfferedCapacity};
use reqwest::StatusCode;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const PASSWORD: &str = "a password that is long";

/// A node with a dashboard, running in this process; it stops when the test
/// ends or `stop` is called.
struct RunningNode {
    /// Where clients store pieces.
    piece_url: String,
    /// Where the operator opens the dashboard.
    dashboard_url: String,
    task: JoinHandle<std::io::Result<()>>,
}

impl RunningNode {
    fn stop(self) {
        self.task.abort();
    }

    /// Waits until the dashboard answers, which it does only after it has
    /// written the setup code.
    async fn wait_until_serving(&self) {
        let url = format!("{}{SESSION_ROUTE}", self.dashboard_url);
        for _ in 0..200 {
            if reqwest::get(&url)
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("the dashboard did not start");
    }
}

/// Starts a node on `data_directory` that offers 1000 bytes and serves the
/// dashboard's files from `files_directory`.
async fn start_node(data_directory: &Path, files_directory: &Path) -> RunningNode {
    let data = NodeData::open(data_directory).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dashboard_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let piece_url = format!("http://{}", listener.local_addr().unwrap());
    let dashboard_url = format!("http://{}", dashboard_listener.local_addr().unwrap());
    let capacity = OfferedCapacity::open(data_directory, Some(1_000)).unwrap();
    let mut dashboard = DashboardSettings::new(
        data_directory.to_path_buf(),
        files_directory.to_path_buf(),
        Arc::new(capacity),
    );
    dashboard.allowed_hosts = vec!["nas.local".to_string()];
    // A cheap hash keeps the tests fast; real nodes use the default.
    dashboard.password_kdf = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    let task = tokio::spawn(mesh_node::serve_with_dashboard(
        listener,
        data,
        NodeSettings::default(),
        dashboard_listener,
        dashboard,
    ));
    let node = RunningNode {
        piece_url,
        dashboard_url,
        task,
    };
    node.wait_until_serving().await;
    node
}

/// A node with fresh data and an empty directory of files.
async fn fresh_node() -> (TempDir, TempDir, RunningNode) {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let node = start_node(data.path(), files.path()).await;
    (data, files, node)
}

/// The setup code the node wrote for the operator.
fn setup_code_in(data_directory: &Path) -> String {
    std::fs::read_to_string(data_directory.join("dashboard_setup_code"))
        .unwrap()
        .trim()
        .to_string()
}

async fn post_json(url: &str, body: &impl serde::Serialize) -> reqwest::Response {
    reqwest::Client::new()
        .post(url)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(body).unwrap())
        .send()
        .await
        .unwrap()
}

/// Tries to set the password with `setup_code`.
async fn set_up(node: &RunningNode, setup_code: &str) -> reqwest::Response {
    let request = SetupRequest {
        setup_code: setup_code.to_string(),
        password: PASSWORD.to_string(),
    };
    post_json(&format!("{}{SETUP_ROUTE}", node.dashboard_url), &request).await
}

async fn log_in(node: &RunningNode, password: &str) -> reqwest::Response {
    let request = LoginRequest {
        password: password.to_string(),
    };
    post_json(&format!("{}{LOGIN_ROUTE}", node.dashboard_url), &request).await
}

/// The `name=value` part of the cookie a response sets, to send back.
fn cookie_of(response: &reqwest::Response) -> String {
    let set_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap();
    set_cookie.split(';').next().unwrap().to_string()
}

async fn get_with(url: &str, cookie: Option<&str>) -> reqwest::Response {
    let mut request = reqwest::Client::new().get(url);
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    request.send().await.unwrap()
}

async fn session_of(node: &RunningNode, cookie: Option<&str>) -> SessionStatus {
    let url = format!("{}{SESSION_ROUTE}", node.dashboard_url);
    let body = get_with(&url, cookie).await.bytes().await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn the_setup_code_sets_the_password_once() {
    let (data, _files, node) = fresh_node().await;
    let setup_code = setup_code_in(data.path());
    assert_eq!(
        session_of(&node, None).await,
        SessionStatus {
            setup_done: false,
            signed_in: false
        }
    );

    let first = set_up(&node, &setup_code).await;
    let cookie = cookie_of(&first);
    let again = set_up(&node, &setup_code).await;

    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(again.status(), StatusCode::CONFLICT);
    assert_eq!(
        session_of(&node, Some(&cookie)).await,
        SessionStatus {
            setup_done: true,
            signed_in: true
        }
    );
    assert!(!data.path().join("dashboard_setup_code").exists());
}

#[tokio::test]
async fn a_password_that_is_too_short_is_refused_and_keeps_the_code() {
    let (data, _files, node) = fresh_node().await;
    let setup_code = setup_code_in(data.path());
    let request = SetupRequest {
        setup_code: setup_code.clone(),
        password: "short".to_string(),
    };

    let refused = post_json(&format!("{}{SETUP_ROUTE}", node.dashboard_url), &request).await;

    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(set_up(&node, &setup_code).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_wrong_setup_code_is_refused_and_too_many_are_throttled() {
    let (data, _files, node) = fresh_node().await;
    let setup_code = setup_code_in(data.path());

    for _ in 0..5 {
        let refused = set_up(&node, "aaaa-aaaa-aaaa-aaaa").await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let throttled = set_up(&node, &setup_code).await;

    // Even the right code has to wait.
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = throttled
        .headers()
        .get("retry-after")
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(wait > 0);
    assert!(!session_of(&node, None).await.setup_done);
}

#[tokio::test]
async fn a_wrong_password_is_refused_and_too_many_are_throttled() {
    let (data, _files, node) = fresh_node().await;
    set_up(&node, &setup_code_in(data.path())).await;

    for _ in 0..5 {
        let refused = log_in(&node, "not the password at all").await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let throttled = log_in(&node, PASSWORD).await;

    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(throttled.headers().contains_key("retry-after"));
}

#[tokio::test]
async fn logging_in_before_setup_is_refused() {
    let (_data, _files, node) = fresh_node().await;

    let refused = log_in(&node, PASSWORD).await;

    assert_eq!(refused.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn the_api_refuses_requests_without_a_session() {
    let (data, _files, node) = fresh_node().await;
    set_up(&node, &setup_code_in(data.path())).await;
    let url = format!("{}{STATUS_ROUTE}", node.dashboard_url);

    let without = get_with(&url, None).await;
    let invented = get_with(&url, Some("mesh_session=0123456789abcdef")).await;

    assert_eq!(without.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(invented.status(), StatusCode::UNAUTHORIZED);
    let body: ApiError = serde_json::from_slice(&without.bytes().await.unwrap()).unwrap();
    assert!(!body.message.is_empty());
}

#[tokio::test]
async fn a_session_works_until_logout() {
    let (data, _files, node) = fresh_node().await;
    set_up(&node, &setup_code_in(data.path())).await;
    let login = log_in(&node, PASSWORD).await;
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = cookie_of(&login);
    let status_url = format!("{}{STATUS_ROUTE}", node.dashboard_url);
    assert_eq!(
        get_with(&status_url, Some(&cookie)).await.status(),
        StatusCode::OK
    );

    let logout = reqwest::Client::new()
        .post(format!("{}{LOGOUT_ROUTE}", node.dashboard_url))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();

    assert_eq!(logout.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        get_with(&status_url, Some(&cookie)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        session_of(&node, Some(&cookie)).await,
        SessionStatus {
            setup_done: true,
            signed_in: false
        }
    );
}

#[tokio::test]
async fn the_session_cookie_is_http_only_strict_and_unguessable() {
    let (data, _files, node) = fresh_node().await;
    set_up(&node, &setup_code_in(data.path())).await;

    let login = log_in(&node, PASSWORD).await;

    let set_cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(set_cookie.contains("Max-Age="));
    // A session id of 32 random bytes in hex.
    let id = set_cookie
        .split(';')
        .next()
        .unwrap()
        .split('=')
        .nth(1)
        .unwrap();
    assert_eq!(id.len(), 64);
}

#[tokio::test]
async fn the_status_counts_the_pieces_the_node_holds() {
    let (data, _files, node) = fresh_node().await;
    let cookie = cookie_of(&set_up(&node, &setup_code_in(data.path())).await);
    let piece = vec![7u8; 300];
    let stored = reqwest::Client::new()
        .put(format!(
            "{}{}?lease_seconds=3600",
            node.piece_url,
            piece_path(&PieceId::of(&piece))
        ))
        .body(piece)
        .send()
        .await
        .unwrap();
    assert!(stored.status().is_success());

    let url = format!("{}{STATUS_ROUTE}", node.dashboard_url);
    let body = get_with(&url, Some(&cookie)).await.bytes().await.unwrap();
    let status: NodeStatus = serde_json::from_slice(&body).unwrap();

    assert_eq!(status.offered_bytes, Some(1_000));
    assert_eq!(status.used_bytes, 300);
    assert_eq!(status.free_bytes, Some(700));
    assert_eq!(status.pieces_held, 1);
    assert!(status.uptime_seconds < 60);
}

#[tokio::test]
async fn a_restarted_node_keeps_the_password_but_not_the_sessions() {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let node = start_node(data.path(), files.path()).await;
    let cookie = cookie_of(&set_up(&node, &setup_code_in(data.path())).await);
    node.stop();

    let restarted = start_node(data.path(), files.path()).await;

    assert_eq!(
        session_of(&restarted, Some(&cookie)).await,
        SessionStatus {
            setup_done: true,
            signed_in: false
        }
    );
    assert_eq!(log_in(&restarted, PASSWORD).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn files_are_served_and_other_paths_fall_back_to_the_index() {
    let (_data, files, node) = fresh_node().await;
    std::fs::write(files.path().join("index.html"), "<p>the dashboard</p>").unwrap();
    std::fs::write(files.path().join("app.js"), "console.log('hello')").unwrap();

    let script = get_with(&format!("{}/app.js", node.dashboard_url), None).await;
    let root = get_with(&format!("{}/", node.dashboard_url), None).await;
    let page = get_with(&format!("{}/settings/network", node.dashboard_url), None).await;

    assert_eq!(script.status(), StatusCode::OK);
    assert!(
        script.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    assert_eq!(script.text().await.unwrap(), "console.log('hello')");
    assert_eq!(root.text().await.unwrap(), "<p>the dashboard</p>");
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(page.text().await.unwrap(), "<p>the dashboard</p>");
}

#[tokio::test]
async fn files_outside_the_directory_are_not_served() {
    let outer = tempfile::tempdir().unwrap();
    let files = outer.path().join("files");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(files.join("index.html"), "<p>the dashboard</p>").unwrap();
    std::fs::write(outer.path().join("secret.txt"), "not for the browser").unwrap();
    let data = tempfile::tempdir().unwrap();
    let node = start_node(data.path(), &files).await;

    // `reqwest` would tidy `..` away, so the request is written by hand.
    let address = node.dashboard_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request =
        format!("GET /../secret.txt HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    tokio::io::AsyncWriteExt::write_all(&mut stream, request.as_bytes())
        .await
        .unwrap();
    let mut answer = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut stream, &mut answer)
        .await
        .unwrap();

    assert!(!answer.contains("not for the browser"));
}

#[tokio::test]
async fn a_placeholder_shows_until_the_files_are_there() {
    let data = tempfile::tempdir().unwrap();
    let missing = data.path().join("no-such-directory");
    let node = start_node(data.path(), &missing).await;

    let page = get_with(&format!("{}/", node.dashboard_url), None).await;

    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.text().await.unwrap().contains("--dashboard-files"));
}

#[tokio::test]
async fn unknown_api_paths_are_errors_not_pages() {
    let (_data, files, node) = fresh_node().await;
    std::fs::write(files.path().join("index.html"), "<p>the dashboard</p>").unwrap();

    let missing = get_with(&format!("{}/api/no-such-route", node.dashboard_url), None).await;

    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(!missing.text().await.unwrap().contains("the dashboard"));
}

#[tokio::test]
async fn the_public_piece_port_does_not_serve_the_dashboard() {
    let (data, files, node) = fresh_node().await;
    std::fs::write(files.path().join("index.html"), "<p>the dashboard</p>").unwrap();
    let cookie = cookie_of(&set_up(&node, &setup_code_in(data.path())).await);

    for path in ["/", "/index.html", SESSION_ROUTE, STATUS_ROUTE, LOGIN_ROUTE] {
        let url = format!("{}{path}", node.piece_url);
        let response = get_with(&url, Some(&cookie)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let login = post_json(
        &format!("{}{LOGIN_ROUTE}", node.piece_url),
        &LoginRequest {
            password: PASSWORD.to_string(),
        },
    )
    .await;
    assert_eq!(login.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_node_without_a_dashboard_writes_no_setup_code() {
    let data = tempfile::tempdir().unwrap();
    let node_data = NodeData::open(data.path()).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/identity", listener.local_addr().unwrap());
    let server = tokio::spawn(mesh_node::serve(
        listener,
        node_data,
        NodeSettings::default(),
    ));

    let identity = get_with(&url, None).await;
    server.abort();

    assert_eq!(identity.status(), StatusCode::OK);
    assert!(!data.path().join("dashboard_setup_code").exists());
}

/// `GET path` on the dashboard, naming `host` in the `Host` header.
async fn get_as_host(node: &RunningNode, path: &str, host: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{}{path}", node.dashboard_url))
        .header("host", host)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_request_that_names_another_site_is_refused() {
    let (_data, files, node) = fresh_node().await;
    std::fs::write(files.path().join("index.html"), "<p>the dashboard</p>").unwrap();

    // What a rebound page sends: its own name, on the dashboard's port.
    for path in [SESSION_ROUTE, STATUS_ROUTE, "/", "/app.js"] {
        let refused = get_as_host(&node, path, "evil.example:7002").await;

        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
        let body = refused.text().await.unwrap();
        assert!(body.contains("--dashboard-allow-host"), "{body}");
        assert!(!body.contains("<p>"), "{body}");
    }
}

#[tokio::test]
async fn localhost_addresses_and_allowed_names_are_answered() {
    let (_data, _files, node) = fresh_node().await;
    let port = node.dashboard_url.rsplit(':').next().unwrap().to_string();

    // The test's own requests name the address too, as a browser would.
    let own_address = get_with(&format!("{}{SESSION_ROUTE}", node.dashboard_url), None).await;
    assert_eq!(own_address.status(), StatusCode::OK);
    for host in [
        format!("localhost:{port}"),
        "LOCALHOST".to_string(),
        format!("192.168.1.20:{port}"),
        format!("[::1]:{port}"),
        // Allowed when the node started.
        format!("nas.local:{port}"),
    ] {
        let answered = get_as_host(&node, SESSION_ROUTE, &host).await;

        assert_eq!(answered.status(), StatusCode::OK, "{host}");
    }
    let not_allowed = get_as_host(&node, SESSION_ROUTE, "other.local").await;
    assert_eq!(not_allowed.status(), StatusCode::FORBIDDEN);
}

/// Sets the password of the node whose data is in `data_directory` and
/// returns the session cookie.
async fn signed_in(data_directory: &Path, node: &RunningNode) -> String {
    cookie_of(&set_up(node, &setup_code_in(data_directory)).await)
}

async fn settings_of(node: &RunningNode, cookie: &str) -> OperatorSettings {
    let url = format!("{}{SETTINGS_ROUTE}", node.dashboard_url);
    let body = get_with(&url, Some(cookie)).await.bytes().await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn put_capacity(node: &RunningNode, cookie: &str, capacity_bytes: u64) -> reqwest::Response {
    reqwest::Client::new()
        .put(format!("{}{SETTINGS_ROUTE}", node.dashboard_url))
        .header("cookie", cookie)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&SettingsUpdate { capacity_bytes }).unwrap())
        .send()
        .await
        .unwrap()
}

async fn store_piece(node: &RunningNode, piece: Vec<u8>) {
    let stored = reqwest::Client::new()
        .put(format!(
            "{}{}?lease_seconds=3600",
            node.piece_url,
            piece_path(&PieceId::of(&piece))
        ))
        .body(piece)
        .send()
        .await
        .unwrap();
    assert!(stored.status().is_success());
}

#[tokio::test]
async fn the_offered_space_starts_at_the_flag_and_the_operator_changes_it() {
    let (data, _files, node) = fresh_node().await;
    let cookie = signed_in(data.path(), &node).await;
    assert_eq!(
        settings_of(&node, &cookie).await,
        OperatorSettings {
            capacity_bytes: Some(1_000),
            used_bytes: 0
        }
    );

    let changed = put_capacity(&node, &cookie, 5_000).await;

    assert_eq!(changed.status(), StatusCode::OK);
    let body = changed.bytes().await.unwrap();
    let answer: OperatorSettings = serde_json::from_slice(&body).unwrap();
    assert_eq!(answer.capacity_bytes, Some(5_000));
    assert_eq!(settings_of(&node, &cookie).await, answer);
    // The status shows the same space.
    let url = format!("{}{STATUS_ROUTE}", node.dashboard_url);
    let body = get_with(&url, Some(&cookie)).await.bytes().await.unwrap();
    let status: NodeStatus = serde_json::from_slice(&body).unwrap();
    assert_eq!(status.offered_bytes, Some(5_000));
    assert_eq!(status.free_bytes, Some(5_000));
}

#[tokio::test]
async fn the_settings_need_a_session() {
    let (data, _files, node) = fresh_node().await;
    signed_in(data.path(), &node).await;

    let read = get_with(&format!("{}{SETTINGS_ROUTE}", node.dashboard_url), None).await;
    let written = put_capacity(&node, "mesh_session=0123456789abcdef", 5_000).await;

    assert_eq!(read.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(written.status(), StatusCode::UNAUTHORIZED);
    // Nothing changed: the node still offers what the flag said.
    let cookie = cookie_of(&log_in(&node, PASSWORD).await);
    assert_eq!(
        settings_of(&node, &cookie).await.capacity_bytes,
        Some(1_000)
    );
}

#[tokio::test]
async fn the_offered_space_cannot_go_below_what_pieces_use() {
    let (data, _files, node) = fresh_node().await;
    let cookie = signed_in(data.path(), &node).await;
    store_piece(&node, vec![7u8; 300]).await;

    let too_little = put_capacity(&node, &cookie, 299).await;

    assert_eq!(too_little.status(), StatusCode::CONFLICT);
    let body: ApiError = serde_json::from_slice(&too_little.bytes().await.unwrap()).unwrap();
    assert!(body.message.contains("300"), "{}", body.message);
    assert_eq!(
        settings_of(&node, &cookie).await,
        OperatorSettings {
            capacity_bytes: Some(1_000),
            used_bytes: 300
        }
    );
    // Exactly what pieces use is allowed.
    assert_eq!(
        put_capacity(&node, &cookie, 300).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_offered_space_survives_a_restart_and_beats_the_flag() {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let node = start_node(data.path(), files.path()).await;
    let cookie = signed_in(data.path(), &node).await;
    assert_eq!(
        put_capacity(&node, &cookie, 8_000).await.status(),
        StatusCode::OK
    );
    node.stop();

    // The node starts again with the same flag, 1,000 bytes.
    let restarted = start_node(data.path(), files.path()).await;

    let cookie = cookie_of(&log_in(&restarted, PASSWORD).await);
    assert_eq!(
        settings_of(&restarted, &cookie).await.capacity_bytes,
        Some(8_000)
    );
}

#[tokio::test]
async fn a_node_without_a_coordinator_has_no_earnings_and_no_price() {
    let (data, _files, node) = fresh_node().await;
    let cookie = signed_in(data.path(), &node).await;
    store_piece(&node, vec![7u8; 300]).await;

    let earnings = get_with(
        &format!("{}{EARNINGS_ROUTE}", node.dashboard_url),
        Some(&cookie),
    )
    .await;
    let returns = get_with(
        &format!("{}{RETURNS_ROUTE}", node.dashboard_url),
        Some(&cookie),
    )
    .await;

    assert_eq!(earnings.status(), StatusCode::CONFLICT);
    assert_eq!(returns.status(), StatusCode::OK);
    let returns: EstimatedReturns =
        serde_json::from_slice(&returns.bytes().await.unwrap()).unwrap();
    assert_eq!(returns.class, None);
    assert_eq!(returns.tokens_per_tb_month, None);
    assert_eq!(returns.estimated_microtokens_per_month_if_full, None);
    assert_eq!(returns.estimated_microtokens_per_month_at_current_use, None);
    assert_eq!(returns.offered_bytes, Some(1_000));
    assert_eq!(returns.used_bytes, 300);
    assert!(returns.note.contains("Estimates"));
}

#[tokio::test]
async fn earnings_and_returns_need_a_session() {
    let (data, _files, node) = fresh_node().await;
    signed_in(data.path(), &node).await;

    for route in [EARNINGS_ROUTE, RETURNS_ROUTE] {
        let refused = get_with(&format!("{}{route}", node.dashboard_url), None).await;

        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED, "{route}");
    }
}

async fn activity_of(node: &RunningNode, cookie: &str) -> NodeActivity {
    let url = format!("{}{ACTIVITY_ROUTE}", node.dashboard_url);
    let body = get_with(&url, Some(cookie)).await.bytes().await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

/// What the node counted over the whole day the series shows.
fn counted_in_the_series(activity: &NodeActivity) -> ActivityCounts {
    let mut sum = ActivityCounts::default();
    for hour in &activity.hours {
        sum.pieces_stored += hour.counts.pieces_stored;
        sum.repairs_received += hour.counts.repairs_received;
        sum.renewals += hour.counts.renewals;
        sum.audits_asked += hour.counts.audits_asked;
        sum.audits_passed += hour.counts.audits_passed;
    }
    sum
}

#[tokio::test]
async fn the_activity_moves_as_pieces_are_stored_renewed_and_audited() {
    let (data, _files, node) = fresh_node().await;
    let cookie = signed_in(data.path(), &node).await;
    let before = activity_of(&node, &cookie).await;
    assert_eq!(before.totals, ActivityCounts::default());
    assert_eq!(before.hours.len(), 24);
    let kept = vec![7u8; 300];
    let kept_id = PieceId::of(&kept);
    store_piece(&node, kept.clone()).await;
    store_piece(&node, vec![8u8; 300]).await;
    let client = reqwest::Client::new();

    // One renewal of a piece the node holds, one of a piece it does not.
    let renewed = client
        .post(format!(
            "{}{}?lease_seconds=7200",
            node.piece_url,
            lease_path(&kept_id)
        ))
        .send()
        .await
        .unwrap();
    let not_held = client
        .post(format!(
            "{}{}?lease_seconds=7200",
            node.piece_url,
            lease_path(&PieceId::of(b"unknown"))
        ))
        .send()
        .await
        .unwrap();
    // One challenge the node answers, one for a piece it does not hold.
    let challenge = ChallengeRequest { segments: vec![0] };
    let answered = post_json(
        &format!("{}{}", node.piece_url, challenge_path(&kept_id)),
        &challenge,
    )
    .await;
    let unanswered = post_json(
        &format!(
            "{}{}",
            node.piece_url,
            challenge_path(&PieceId::of(b"unknown"))
        ),
        &challenge,
    )
    .await;

    assert_eq!(renewed.status(), StatusCode::OK);
    assert_eq!(not_held.status(), StatusCode::NOT_FOUND);
    assert_eq!(answered.status(), StatusCode::OK);
    assert_eq!(unanswered.status(), StatusCode::NOT_FOUND);
    let after = activity_of(&node, &cookie).await;
    let expected = ActivityCounts {
        pieces_stored: 2,
        repairs_received: 0,
        renewals: 1,
        audits_asked: 2,
        audits_passed: 1,
    };
    assert_eq!(after.totals, expected);
    // The same counts are in the hours of the series, however the test fell
    // across an hour.
    assert_eq!(counted_in_the_series(&after), expected);
    assert_eq!(after.hours.len(), 24);
    assert!(
        after
            .hours
            .windows(2)
            .all(|pair| pair[1].hour_start == pair[0].hour_start + 3600)
    );
    assert!(after.counting_since > 0);
}

#[tokio::test]
async fn the_activity_survives_a_restart() {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let node = start_node(data.path(), files.path()).await;
    store_piece(&node, vec![7u8; 300]).await;
    node.stop();
    // The first node's server task stopped; its data directory is reopened
    // by a new one.
    let restarted = start_node(data.path(), files.path()).await;
    let cookie = signed_in(data.path(), &restarted).await;

    let activity = activity_of(&restarted, &cookie).await;

    assert_eq!(activity.totals.pieces_stored, 1);
}

#[tokio::test]
async fn a_node_with_no_linked_account_says_so() {
    let (data, _files, node) = fresh_node().await;
    let cookie = signed_in(data.path(), &node).await;

    let response = get_with(
        &format!("{}{ACCOUNT_SYNC_ROUTE}", node.dashboard_url),
        Some(&cookie),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let sync: AccountSync = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(
        sync,
        AccountSync {
            linked: false,
            email: None,
            files: None,
            read_at: None,
            error: None,
        }
    );
}

#[tokio::test]
async fn the_activity_and_account_sync_need_a_session() {
    let (data, _files, node) = fresh_node().await;
    signed_in(data.path(), &node).await;

    for route in [ACTIVITY_ROUTE, ACCOUNT_SYNC_ROUTE] {
        let refused = get_with(&format!("{}{route}", node.dashboard_url), None).await;

        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED, "{route}");
    }
}
