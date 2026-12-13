//! Setting a node up from its dashboard: the speed test and the gate on it,
//! the estimate, and what survives a restart. Linking the operator's account
//! needs a real coordinator and nodes, so it is tested in `mesh-coordinator`'s
//! `tests/onboarding.rs`.
//!
//! The coordinator here is a fake that answers the speed test with whatever
//! speed a test sets, so the gate is tried at exact speeds rather than at
//! whatever speed the machine running the tests has.

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mesh_core::prices::{NodeClass, PRICES_ROUTE, PriceTable};
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::speed_test::{
    DOWNLOAD_TEST_ROUTE, SpeedTestResult, UPLOAD_TEST_ROUTE, speed_test_body,
};
use mesh_node::dashboard_api::{
    ApiError, LOGIN_ROUTE, MINIMUM_UPLOAD_BITS_PER_SECOND, ONBOARDING_ACCOUNT_ROUTE,
    ONBOARDING_ESTIMATE_ROUTE, ONBOARDING_ROUTE, ONBOARDING_SPACE_ROUTE,
    ONBOARDING_SPEED_TEST_ROUTE, OnboardingEstimate, OnboardingStatus, OnboardingStep,
    SESSION_ROUTE, SETUP_ROUTE, SettingsUpdate, SetupRequest,
};
use mesh_node::{DashboardSettings, NodeData, NodeSettings, OfferedCapacity, OnboardingSettings};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const PASSWORD: &str = "a password that is long";

/// What the fake coordinator answers a speed test with.
#[derive(Clone, Copy)]
enum Answer {
    /// The coordinator timed the node's upload at this speed, or could not.
    Upload(Option<u64>),
    /// The node asked a moment ago.
    TooSoon,
    /// The coordinator does not know the node.
    NotRegistered,
}

/// A coordinator that answers speed tests as told and serves the starting
/// price table.
struct FakeCoordinator {
    url: String,
    answer: Arc<Mutex<Answer>>,
}

impl FakeCoordinator {
    async fn start(answer: Answer) -> Self {
        let answer = Arc::new(Mutex::new(answer));
        let table = Signed::sign(&SigningKey::from_bytes(&[3; 32]), PriceTable::starting(1));
        let app = Router::new()
            .route(UPLOAD_TEST_ROUTE, post(upload_test))
            .route(DOWNLOAD_TEST_ROUTE, post(download_test))
            .route(PRICES_ROUTE, get(move || async move { Json(table) }))
            .with_state(answer.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        FakeCoordinator { url, answer }
    }

    fn answer_with(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }
}

async fn upload_test(State(answer): State<Arc<Mutex<Answer>>>) -> Response {
    let answer = *answer.lock().unwrap();
    match answer {
        Answer::Upload(upload_bits_per_second) => Json(SpeedTestResult {
            upload_bits_per_second,
        })
        .into_response(),
        Answer::TooSoon => {
            let mut headers = HeaderMap::new();
            headers.insert(header::RETRY_AFTER, "17".parse().unwrap());
            (StatusCode::TOO_MANY_REQUESTS, headers, "a moment ago").into_response()
        }
        Answer::NotRegistered => (StatusCode::CONFLICT, "not registered").into_response(),
    }
}

async fn download_test() -> Vec<u8> {
    speed_test_body()
}

/// A node with a dashboard, running in this process.
struct RunningNode {
    dashboard_url: String,
    task: JoinHandle<std::io::Result<()>>,
    /// The `name=value` of the session cookie.
    cookie: String,
}

impl RunningNode {
    fn stop(self) {
        self.task.abort();
    }

    async fn get(&self, route: &str) -> reqwest::Response {
        reqwest::Client::new()
            .get(format!("{}{route}", self.dashboard_url))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap()
    }

    async fn post(&self, route: &str, body: &impl serde::Serialize) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("{}{route}", self.dashboard_url))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(serde_json::to_vec(body).unwrap())
            .send()
            .await
            .unwrap()
    }

    /// Runs the speed test and returns the status it answers.
    async fn speed_test(&self) -> OnboardingStatus {
        let response = self.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;
        assert_eq!(response.status(), StatusCode::OK);
        read(response).await
    }

    async fn status(&self) -> OnboardingStatus {
        read(self.get(ONBOARDING_ROUTE).await).await
    }

    async fn estimate(&self, query: &str) -> reqwest::Response {
        self.get(&format!("{ONBOARDING_ESTIMATE_ROUTE}{query}"))
            .await
    }

    async fn put_space(&self, capacity_bytes: u64) -> reqwest::Response {
        reqwest::Client::new()
            .put(format!("{}{ONBOARDING_SPACE_ROUTE}", self.dashboard_url))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&SettingsUpdate { capacity_bytes }).unwrap())
            .send()
            .await
            .unwrap()
    }
}

async fn read<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> T {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

async fn message_of(response: reqwest::Response) -> String {
    read::<ApiError>(response).await.message
}

/// Starts a node on `data_directory` that offers 1000 bytes, has
/// `coordinator` as its coordinator if it is given, and judges speed tests
/// by `onboarding`. Signs in to its dashboard, setting the password if the
/// node has none yet.
async fn start_node(
    data_directory: &Path,
    coordinator: Option<&str>,
    onboarding: OnboardingSettings,
) -> RunningNode {
    let files = tempfile::tempdir().unwrap();
    let data = NodeData::open(data_directory).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dashboard_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dashboard_url = format!("http://{}", dashboard_listener.local_addr().unwrap());
    let capacity = OfferedCapacity::open(data_directory, Some(1_000)).unwrap();
    let mut settings = DashboardSettings::new(
        data_directory.to_path_buf(),
        files.path().to_path_buf(),
        Arc::new(capacity),
    );
    settings.coordinator = coordinator.map(str::to_string);
    settings.onboarding = onboarding;
    // A cheap hash keeps the tests fast; real nodes use the default.
    settings.password_kdf = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    let task = tokio::spawn(mesh_node::serve_with_dashboard(
        listener,
        data,
        NodeSettings::default(),
        dashboard_listener,
        settings,
    ));
    let cookie = sign_in(&dashboard_url, data_directory).await;
    RunningNode {
        dashboard_url,
        task,
        cookie,
    }
}

/// Signs in to the dashboard at `dashboard_url`, once it is serving: with
/// the setup code if the node has no password yet, with the password if it
/// has. Returns the session cookie.
async fn sign_in(dashboard_url: &str, data_directory: &Path) -> String {
    for _ in 0..200 {
        let answered = reqwest::get(format!("{dashboard_url}{SESSION_ROUTE}")).await;
        if answered.is_ok_and(|response| response.status().is_success()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let client = reqwest::Client::new();
    let response = match std::fs::read_to_string(data_directory.join("dashboard_setup_code")) {
        Ok(setup_code) => {
            let request = SetupRequest {
                setup_code: setup_code.trim().to_string(),
                password: PASSWORD.to_string(),
            };
            client
                .post(format!("{dashboard_url}{SETUP_ROUTE}"))
                .header("content-type", "application/json")
                .body(serde_json::to_vec(&request).unwrap())
                .send()
                .await
                .unwrap()
        }
        Err(_) => client
            .post(format!("{dashboard_url}{LOGIN_ROUTE}"))
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&serde_json::json!({ "password": PASSWORD })).unwrap())
            .send()
            .await
            .unwrap(),
    };
    let set_cookie = response.headers()["set-cookie"].to_str().unwrap();
    set_cookie.split(';').next().unwrap().to_string()
}

/// A node that offers 1000 bytes, with a fake coordinator that answers a
/// speed test with `answer`, and the real minimum.
async fn node_with(answer: Answer) -> (TempDir, FakeCoordinator, RunningNode) {
    let data = tempfile::tempdir().unwrap();
    let coordinator = FakeCoordinator::start(answer).await;
    let node = start_node(
        data.path(),
        Some(&coordinator.url),
        OnboardingSettings::default(),
    )
    .await;
    (data, coordinator, node)
}

#[test]
fn the_minimum_is_25_megabits_per_second_of_upload() {
    assert_eq!(MINIMUM_UPLOAD_BITS_PER_SECOND, 25_000_000);
    assert_eq!(
        OnboardingSettings::default().minimum_upload_bits_per_second,
        25_000_000
    );
}

#[tokio::test]
async fn a_node_below_the_minimum_stops_and_is_told_why() {
    let (_data, _coordinator, node) = node_with(Answer::Upload(Some(24_999_999))).await;

    let status = node.speed_test().await;

    let speed_test = status.speed_test.unwrap();
    assert!(!speed_test.passed);
    assert_eq!(speed_test.upload_bits_per_second, Some(24_999_999));
    assert!(speed_test.message.contains("25 Mbit/s"));
    assert!(speed_test.message.contains("no price class"));
    assert!(speed_test.message.contains("Setting up stops here"));
    // The download was timed too, against the fake coordinator's speed test.
    assert!(speed_test.download_bits_per_second.is_some());
    assert_eq!(status.next_step, Some(OnboardingStep::SpeedTest));
}

#[tokio::test]
async fn the_steps_after_a_failed_speed_test_are_refused_and_change_nothing() {
    let (data, _coordinator, node) = node_with(Answer::Upload(Some(10_000_000))).await;
    node.speed_test().await;

    let estimate = node.estimate("").await;
    let account = node
        .post(
            ONBOARDING_ACCOUNT_ROUTE,
            &serde_json::json!({ "email": "ana@example.org", "password": "pw" }),
        )
        .await;
    let space = node.put_space(5_000).await;

    for refused in [estimate, account, space] {
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert!(message_of(refused).await.contains("25 Mbit/s"));
    }
    let status = node.status().await;
    assert_eq!(status.offered_bytes, Some(1_000));
    assert!(!status.space_chosen);
    assert_eq!(status.account_email, None);
    assert!(!data.path().join("operator_account.key").exists());
}

#[tokio::test]
async fn a_node_at_the_minimum_goes_on() {
    let (_data, _coordinator, node) = node_with(Answer::Upload(Some(25_000_000))).await;

    let status = node.speed_test().await;

    let speed_test = status.speed_test.unwrap();
    assert!(speed_test.passed);
    assert!(speed_test.message.contains("enough"));
    assert_eq!(status.next_step, Some(OnboardingStep::Account));
}

#[tokio::test]
async fn the_minimum_can_be_set_for_tests() {
    let data = tempfile::tempdir().unwrap();
    let coordinator = FakeCoordinator::start(Answer::Upload(Some(30_000_000))).await;
    let strict = OnboardingSettings {
        minimum_upload_bits_per_second: 40_000_000,
        ..OnboardingSettings::default()
    };
    let node = start_node(data.path(), Some(&coordinator.url), strict).await;

    let status = node.speed_test().await;

    assert_eq!(status.minimum_upload_bits_per_second, 40_000_000);
    assert!(!status.speed_test.unwrap().passed);
}

#[tokio::test]
async fn an_upload_the_coordinator_could_not_time_does_not_pass() {
    let (_data, _coordinator, node) = node_with(Answer::Upload(None)).await;

    let status = node.speed_test().await;

    let speed_test = status.speed_test.unwrap();
    assert!(!speed_test.passed);
    assert_eq!(speed_test.upload_bits_per_second, None);
    assert!(speed_test.message.contains("public URL"));
}

#[tokio::test]
async fn a_speed_test_asked_too_soon_tells_the_page_to_wait() {
    let (_data, _coordinator, node) = node_with(Answer::TooSoon).await;

    let response = node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["retry-after"], "17");
}

#[tokio::test]
async fn a_node_the_coordinator_does_not_know_is_told_to_wait_for_its_registration() {
    let (_data, _coordinator, node) = node_with(Answer::NotRegistered).await;

    let response = node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;

    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(message_of(response).await.contains("not registered"));
}

#[tokio::test]
async fn a_node_without_a_coordinator_cannot_be_set_up() {
    let data = tempfile::tempdir().unwrap();
    let node = start_node(data.path(), None, OnboardingSettings::default()).await;

    let status = node.status().await;
    let speed_test = node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;

    assert_eq!(status.next_step, Some(OnboardingStep::SpeedTest));
    assert_eq!(speed_test.status(), StatusCode::CONFLICT);
    assert!(message_of(speed_test).await.contains("no coordinator"));
}

#[tokio::test]
async fn the_onboarding_routes_need_a_session() {
    let (_data, _coordinator, node) = node_with(Answer::Upload(Some(30_000_000))).await;
    let client = reqwest::Client::new();
    let url = |route: &str| format!("{}{route}", node.dashboard_url);

    let responses = [
        client.get(url(ONBOARDING_ROUTE)).send().await.unwrap(),
        client
            .post(url(ONBOARDING_SPEED_TEST_ROUTE))
            .send()
            .await
            .unwrap(),
        client
            .get(url(ONBOARDING_ESTIMATE_ROUTE))
            .send()
            .await
            .unwrap(),
        client
            .post(url(ONBOARDING_ACCOUNT_ROUTE))
            .header("content-type", "application/json")
            .body(r#"{"email":"a@b.c","password":"pw"}"#)
            .send()
            .await
            .unwrap(),
        client
            .put(url(ONBOARDING_SPACE_ROUTE))
            .header("content-type", "application/json")
            .body(r#"{"capacity_bytes":5000}"#)
            .send()
            .await
            .unwrap(),
    ];

    for response in responses {
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn the_estimate_is_the_best_class_the_speed_allows_with_its_assumptions() {
    let (_data, coordinator, node) = node_with(Answer::Upload(Some(30_000_000))).await;
    let table = PriceTable::starting(1);
    let one_tb = 1_000_000_000_000;
    node.speed_test().await;

    let slow = node.estimate(&format!("?capacity_bytes={one_tb}")).await;
    coordinator.answer_with(Answer::Upload(Some(60_000_000)));
    node.speed_test().await;
    let standard = node.estimate("").await;

    assert_eq!(slow.status(), StatusCode::OK);
    let slow: OnboardingEstimate = read(slow).await;
    let archive_price = table.price_of(NodeClass::Archive).unwrap();
    assert_eq!(slow.class, Some(NodeClass::Archive));
    assert_eq!(slow.required_uptime_permille, Some(950));
    assert_eq!(slow.tokens_per_tb_month, Some(archive_price));
    assert_eq!(slow.offered_bytes, Some(one_tb));
    assert_eq!(
        slow.estimated_microtokens_per_month_if_full,
        Some(archive_price * 1_000_000)
    );
    assert!(slow.assumptions.contains("at least 95% of the time"));
    assert!(slow.assumptions.contains("audits"));
    assert!(slow.note.contains("Estimates"));
    // Without a query the estimate is for the space the node offers now.
    let standard: OnboardingEstimate = read(standard).await;
    assert_eq!(standard.class, Some(NodeClass::Standard));
    assert_eq!(standard.offered_bytes, Some(1_000));
    assert_eq!(
        standard.estimated_microtokens_per_month_if_full,
        Some(table.price_of(NodeClass::Standard).unwrap() * 1_000_000 * 1_000 / one_tb)
    );
}

#[tokio::test]
async fn the_space_step_offers_the_space_and_is_done() {
    let (_data, _coordinator, node) = node_with(Answer::Upload(Some(30_000_000))).await;
    node.speed_test().await;

    let response = node.put_space(5_000).await;

    assert_eq!(response.status(), StatusCode::OK);
    let status: OnboardingStatus = read(response).await;
    assert!(status.space_chosen);
    assert_eq!(status.offered_bytes, Some(5_000));
}

#[tokio::test]
async fn a_restarted_node_resumes_where_it_left_off() {
    let data = tempfile::tempdir().unwrap();
    let coordinator = FakeCoordinator::start(Answer::Upload(Some(30_000_000))).await;
    let node = start_node(
        data.path(),
        Some(&coordinator.url),
        OnboardingSettings::default(),
    )
    .await;
    let before = node.speed_test().await;
    node.put_space(5_000).await;
    let before_restart = node.status().await;
    node.stop();

    // No answer from the coordinator is needed: what was done is kept.
    let node = start_node(data.path(), None, OnboardingSettings::default()).await;
    let after_restart = node.status().await;

    assert!(before.speed_test.as_ref().unwrap().passed);
    assert_eq!(after_restart, before_restart);
    assert!(after_restart.speed_test.unwrap().passed);
    assert!(after_restart.space_chosen);
    assert_eq!(after_restart.offered_bytes, Some(5_000));
    // The account is still to do.
    assert_eq!(after_restart.next_step, Some(OnboardingStep::Account));
}
