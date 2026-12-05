//! Videos to download, `GET /download/<video>/<lines>p.mp4`: a rendition with its sound as one MP4
//! file, which `youcraft_transcode::download` lays out over the track files the player streams.
//!
//! It is served to whoever may watch the video, cached as its media is, named after its title,
//! and by byte range, so that a download resumes where it stopped. The file is read from the track
//! files a block at a time, each read a short blocking task, so a slow client holds no thread.

use std::io;
use std::ops::Range;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use youcraft_api::routes::{self, media_files};
use youcraft_api::{ApiError, VideoId};
use youcraft_transcode::download::Download;

use crate::http::error_response;
use crate::media::cache_control;
use crate::site::{Caller, Site};

/// How many bytes are read from the track files at once.
const BLOCK: u64 = 1 << 20;

/// The bytes a `Range` header asks of a file of `length` bytes: `None` for the whole file, as when
/// it asks for several ranges or is malformed (RFC 9110 lets a server ignore it), and `Err` for a
/// range that holds no byte of the file.
fn requested(range: Option<&HeaderValue>, length: u64) -> Result<Option<Range<u64>>, ()> {
    let Some(spec) = range
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().strip_prefix("bytes="))
        .filter(|spec| !spec.contains(','))
    else {
        return Ok(None);
    };
    let Some((first, last)) = spec.trim().split_once('-') else {
        return Ok(None);
    };
    let number = |text: &str| -> Option<u64> {
        let digits = text.trim();
        let plain = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| digits.parse().ok()).flatten()
    };
    let range = match (first.trim().is_empty(), last.trim().is_empty()) {
        // the last `n` bytes
        (true, false) => match number(last) {
            Some(n) => length.saturating_sub(n)..length,
            None => return Ok(None),
        },
        // from `first` to the end
        (false, true) => match number(first) {
            Some(first) => first..length,
            None => return Ok(None),
        },
        (false, false) => match (number(first), number(last)) {
            (Some(first), Some(last)) if first <= last => first..last.saturating_add(1).min(length),
            _ => return Ok(None),
        },
        (true, true) => return Ok(None),
    };
    if range.start >= range.end {
        return Err(());
    }
    Ok(Some(range))
}

/// The `Content-Disposition` that saves a download as `title`.mp4: quoted in ASCII, every other
/// character an underscore, for old clients, and whole in UTF-8 (RFC 6266) for the others.
fn attachment(title: &str) -> HeaderValue {
    let name = format!("{}.mp4", title.trim());
    let ascii: String = name
        .chars()
        .map(|c| match c {
            ' '..='~' if c != '"' && c != '\\' => c,
            _ => '_',
        })
        .collect();
    let value = format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
        routes::encode_component(&name)
    );
    HeaderValue::from_str(&value).unwrap_or(HeaderValue::from_static("attachment"))
}

/// The bytes `range` of `download`, read a block at a time.
fn body(download: Arc<Download>, range: Range<u64>) -> Body {
    let end = range.end;
    let blocks = futures_util::stream::try_unfold(range.start, move |at| {
        let download = Arc::clone(&download);
        async move {
            if at >= end {
                return Ok(None);
            }
            let to = at.saturating_add(BLOCK).min(end);
            let block = tokio::task::spawn_blocking(move || {
                let mut block = Vec::new();
                download.write_range(at..to, &mut block).map(|()| block)
            })
            .await
            .map_err(io::Error::other)??;
            Ok::<_, io::Error>(Some((Bytes::from(block), to)))
        }
    });
    Body::from_stream(blocks)
}

/// Serve the download `file` of `video` to `caller`, the range `headers` ask for.
pub async fn serve(
    site: &Site,
    caller: Caller,
    (video, file): (&str, &str),
    headers: &HeaderMap,
) -> Response {
    let (Ok(video), Some(lines)) = (video.parse::<VideoId>(), routes::download_lines(file)) else {
        return error_response(&ApiError::NotFound);
    };
    let reader = caller.reader();
    let served = match site.db(move |store| store.served(video, reader)).await {
        Ok(Some(served)) => served,
        Ok(None) => return error_response(&ApiError::NotFound),
        Err(error) => return error_response(&error),
    };
    let media = site.config().media().join(video.to_string());
    let picture = media.join(media_files::rendition(lines));
    let sound = media.join(media_files::AUDIO);
    let opened = tokio::task::spawn_blocking(move || {
        if !picture.is_file() {
            return Ok(None);
        }
        let sound = sound.is_file().then_some(sound);
        Download::open(&picture, sound.as_deref()).map(Some)
    })
    .await;
    let download = match opened {
        Ok(Ok(Some(download))) => Arc::new(download),
        Ok(Ok(None)) => return error_response(&ApiError::NotFound),
        Ok(Err(error)) => {
            tracing::error!("download of video {video} at {lines}p: {error}");
            return error_response(&ApiError::Internal);
        }
        Err(error) => {
            tracing::error!("download of video {video} at {lines}p: {error}");
            return error_response(&ApiError::Internal);
        }
    };
    let length = download.len();
    let (status, range) = match requested(headers.get(header::RANGE), length) {
        Ok(None) => (StatusCode::OK, 0..length),
        Ok(Some(range)) => (StatusCode::PARTIAL_CONTENT, range),
        Err(()) => {
            let unsatisfiable = format!("bytes */{length}");
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, unsatisfiable)],
            )
                .into_response();
        }
    };
    let mut response = Response::new(body(download, range.clone()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from(range.end - range.start),
    );
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control(served.audience)),
    );
    headers.insert(header::CONTENT_DISPOSITION, attachment(&served.title));
    if status == StatusCode::PARTIAL_CONTENT {
        let part = format!("bytes {}-{}/{length}", range.start, range.end - 1);
        if let Ok(part) = HeaderValue::from_str(&part) {
            headers.insert(header::CONTENT_RANGE, part);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use http_body_util::BodyExt;
    use youcraft_transcode::synthetic::{self, Synthetic, Tone};

    use super::*;
    use crate::uploads::tests::{creator, site};

    #[test]
    fn a_range_is_one_span_of_the_file_or_the_whole_of_it() {
        let ask = |range: &str| requested(Some(&HeaderValue::from_str(range).unwrap()), 100);
        assert_eq!(requested(None, 100), Ok(None));
        assert_eq!(ask("bytes=0-9"), Ok(Some(0..10)));
        assert_eq!(ask("bytes=90-"), Ok(Some(90..100)));
        assert_eq!(ask("bytes=-30"), Ok(Some(70..100)));
        assert_eq!(ask("bytes=-300"), Ok(Some(0..100)));
        assert_eq!(ask("bytes=50-1000"), Ok(Some(50..100)));
        for whole in [
            "bytes=0-1,5-6",
            "bytes=9-3",
            "bytes=x-",
            "items=0-9",
            "bytes=-",
            "bytes=+1-",
        ] {
            assert_eq!(ask(whole), Ok(None), "{whole}");
        }
        for nothing in ["bytes=100-", "bytes=-0", "bytes=200-300"] {
            assert_eq!(ask(nothing), Err(()), "{nothing}");
        }
    }

    #[test]
    fn a_download_is_named_after_its_title_in_any_script() {
        assert_eq!(
            attachment("Le \"chat\" été"),
            "attachment; filename=\"Le _chat_ _t_.mp4\"; \
             filename*=UTF-8''Le%20%22chat%22%20%C3%A9t%C3%A9.mp4"
        );
    }

    #[tokio::test]
    async fn a_private_video_downloads_for_its_channel_only_and_by_range() {
        let (site, _dir) = site("download");
        let (owner, video) = creator(&site).await;
        let spec = Synthetic {
            width: 640,
            height: 360,
            par: (1, 1),
            fps: (30, 1),
            frames: 30,
            sound: Some(Tone::stereo(440)),
            hue: 10,
        };
        let media = site.config().media().join(video.to_string());
        std::fs::create_dir_all(&media).unwrap();
        let upload = site.config().data.join("upload.mp4");
        synthetic::write_mp4(&spec, &upload).unwrap();
        let source = youcraft_transcode::open(&upload).unwrap();
        let plan = youcraft_transcode::plan(&source).unwrap();
        youcraft_transcode::transcode(&source, &plan, &media, &|_| {}).unwrap();

        let name = video.to_string();
        let get = |caller, file: &'static str, range: Option<&'static str>| {
            let site = &site;
            let name = &name;
            async move {
                let mut headers = HeaderMap::new();
                if let Some(range) = range {
                    headers.insert(header::RANGE, HeaderValue::from_static(range));
                }
                serve(site, caller, (name, file), &headers).await
            }
        };
        let anonymous = get(Caller::ANONYMOUS, "360p.mp4", None).await;
        assert_eq!(anonymous.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            get(owner, "1080p.mp4", None).await.status(),
            StatusCode::NOT_FOUND
        );

        let whole = get(owner, "360p.mp4", None).await;
        assert_eq!(whole.status(), StatusCode::OK);
        assert_eq!(whole.headers()[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(
            whole.headers()[header::CACHE_CONTROL],
            "private, max-age=3600"
        );
        let length: u64 = whole.headers()[header::CONTENT_LENGTH]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let bytes = whole.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(bytes.len() as u64, length);
        assert_eq!(&bytes[4..8], b"ftyp");

        let tail = get(owner, "360p.mp4", Some("bytes=1000-")).await;
        assert_eq!(tail.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            tail.headers()[header::CONTENT_RANGE],
            format!("bytes 1000-{}/{length}", length - 1).as_str()
        );
        let rest = tail.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(rest, bytes.slice(1000..));
        let past = get(owner, "360p.mp4", Some("bytes=999999999-")).await;
        assert_eq!(past.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    }
}
