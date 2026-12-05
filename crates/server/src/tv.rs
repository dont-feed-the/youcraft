//! The TV layout, `GET /tv`: the browser enters it and goes home, as on YouTube's `/tv`;
//! `/tv?leave` takes it out again. The choice is the browser's alone, kept in a cookie that
//! every page reads to mark its document, so a TV's app enters it once.

use axum::extract::RawQuery;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use youcraft_api::routes;

use crate::cookies;

/// Enter the TV layout, or leave it with `?leave`, then go to the home page.
pub async fn enter(RawQuery(query): RawQuery) -> Response {
    let cookie = if query.as_deref() == Some(routes::TV_LEAVE) {
        cookies::remove(cookies::TV)
    } else {
        cookies::set(
            cookies::TV,
            "1",
            i64::from(youcraft_api::cookies::MAX_AGE),
            "Lax",
        )
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::LOCATION,
        header::HeaderValue::from_static(routes::HOME),
    );
    if let Some(cookie) = cookie {
        headers.insert(header::SET_COOKIE, cookie);
    }
    (StatusCode::SEE_OTHER, headers).into_response()
}

/// Whether the request carrying `headers` comes from a browser in the TV layout.
pub fn chosen(headers: &HeaderMap) -> bool {
    cookies::read(headers, cookies::TV) == Some("1")
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;

    use super::*;
    use crate::http::tests::{send, set_cookie, site};

    fn get(path: &str, cookie: &str) -> Request<Body> {
        Request::get(path)
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn a_browser_enters_the_tv_layout_and_leaves_it() {
        let (_, routes) = site();
        let (status, headers, _) = send(&routes, get(routes::TV, "")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], routes::HOME);
        assert_eq!(set_cookie(&headers, cookies::TV), Some("1"));

        let (_, _, tv) = send(&routes, get(routes::HOME, "__Host-tv=1")).await;
        let (_, _, plain) = send(&routes, get(routes::HOME, "")).await;
        let marked = |html: &str| html.contains("<html") && html.contains("data-tv");
        assert!(marked(&tv), "the home page in the TV layout");
        assert!(!marked(&plain), "the home page elsewhere");

        let (status, headers, _) = send(&routes, get("/tv?leave", "__Host-tv=1")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(set_cookie(&headers, cookies::TV), Some(""));
    }
}
