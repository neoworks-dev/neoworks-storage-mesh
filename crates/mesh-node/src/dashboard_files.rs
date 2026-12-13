//! The dashboard's pages, served from a directory.
//!
//! The directory holds the static build of the dashboard's frontend. A path
//! that names a file in it gets that file; any other path gets `index.html`,
//! so a page the frontend draws itself, such as `/settings`, still loads when
//! it is opened or reloaded directly. When the directory has no `index.html`
//! yet, a placeholder page says where to put one.

use std::io;
use std::path::PathBuf;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use tower_http::services::ServeDir;

/// What visitors see while the directory has no `index.html`.
const PLACEHOLDER_PAGE: &str = "<!doctype html>
<html lang=\"en\">
<head><meta charset=\"utf-8\"><title>Node dashboard</title></head>
<body>
<h1>Node dashboard</h1>
<p>The node is running, but it has no dashboard files to show yet.
Put the dashboard's build in the directory given by
<code>--dashboard-files</code>.</p>
</body>
</html>
";

/// A router that serves the files in `directory` for every path it is given.
///
/// Paths that climb out of the directory with `..` are refused by the file
/// service, so a visitor can't read anything else on the node's machine.
pub(crate) fn router(directory: PathBuf) -> Router {
    let index_path = directory.join("index.html");
    let index = get(move || serve_index(index_path.clone()));
    Router::new().fallback_service(ServeDir::new(directory).fallback(index))
}

/// The directory's `index.html`, or the placeholder page when it has none.
async fn serve_index(index_path: PathBuf) -> Response {
    // Read on every request rather than at start, so a build copied in while
    // the node runs shows up without a restart.
    let page = match tokio::fs::read_to_string(index_path).await {
        Ok(page) => page,
        Err(error) if error.kind() == io::ErrorKind::NotFound => PLACEHOLDER_PAGE.to_string(),
        Err(error) => {
            eprintln!("reading the dashboard's index.html: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // `no-cache` makes browsers ask again each time, so a new build of the
    // frontend is picked up; its assets have names that change with them.
    ([(header::CACHE_CONTROL, "no-cache")], Html(page)).into_response()
}
