//! Mailbox key lookups over HTTP: every email gets a record, and one address
//! gets only so many lookups in a minute.

use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::mailbox::MAILBOX_KEYS_ROUTE;
use mesh_core::pointer::Pointer;
use reqwest::header::RETRY_AFTER;
use reqwest::{StatusCode, Url};
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn start_coordinator() -> (TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(mesh_coordinator::serve(
        listener,
        data,
        CoordinatorSettings::default(),
    ));
    (directory, url)
}

async fn look_up(coordinator: &str, email: &str) -> reqwest::Response {
    let base = format!("{coordinator}{MAILBOX_KEYS_ROUTE}");
    let url = Url::parse_with_params(&base, [("email", email)]).unwrap();
    reqwest::Client::new().get(url).send().await.unwrap()
}

#[tokio::test]
async fn an_address_gets_twenty_lookups_a_minute_whether_or_not_the_emails_have_keys() {
    let (_data, coordinator) = start_coordinator().await;

    let mut statuses = Vec::new();
    for index in 0..21 {
        // None of these emails has a key; each still gets a record.
        let response = look_up(&coordinator, &format!("person-{index}@example.org")).await;
        statuses.push(response.status());
        if response.status() == StatusCode::OK {
            let body = response.bytes().await.unwrap();
            let pointer: Pointer = serde_json::from_slice(&body).unwrap();
            assert_eq!(pointer.verify(), Ok(()));
        } else {
            let wait: u64 = response.headers()[RETRY_AFTER]
                .to_str()
                .unwrap()
                .parse()
                .unwrap();
            assert!((1..=60).contains(&wait));
        }
    }

    let mut expected = vec![StatusCode::OK; 20];
    expected.push(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(statuses, expected);
}
