use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use reqwest::{Client, Response, Url};

/// Progress callback: (downloaded_bytes, total_bytes_if_known)
pub type ProgressFn = Box<dyn Fn(u64, Option<u64>) + Send>;

/// Metadata checks are optional, so they give up quickly on a slow server.
const HEAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// A transfer that receives nothing for this long has stalled and fails, so a
/// server that stops answering cannot hang setup.
pub(crate) const STALL_TIMEOUT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_secs(1)
} else {
    std::time::Duration::from_secs(30)
};

/// How often a resumable download calls its progress callback while it waits
/// for bytes, so a cancel (an error from the callback) stops it right away.
const HEARTBEAT: std::time::Duration = std::time::Duration::from_millis(250);

/// How long a resumable download measures its speed before deciding the
/// mirror it was sent to is too slow.
const SPEED_WINDOW: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(20)
};

/// A redirected download that gets fewer bytes than this in a
/// [`SPEED_WINDOW`] (about 256 KiB/s) asks for the file again, so the host
/// can pick another mirror. GameBanana picks one per request, and some are
/// much slower than others.
// 20 × 256 KiB, written out: tests use 5, so no test could check the math.
const SLOW_WINDOW_BYTES: u64 = if cfg!(test) { 5 } else { 5_242_880 };

/// How many times one download may ask for another mirror.
const MIRROR_RETRIES: usize = 3;

/// Run HTTP work to completion from a blocking thread.
///
/// Every download shares one small runtime and one [`Client`], so parallel mod
/// installs reuse pooled connections and TLS sessions instead of paying a new
/// handshake (and a new runtime) per request. Must be called from a blocking
/// thread (e.g. `gio::spawn_blocking`), NOT from an async context.
pub(crate) fn block_on<F: Future>(future: F) -> Result<F::Output> {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

    let runtime = match RUNTIME.get() {
        Some(runtime) => runtime,
        None => {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("adventure-mods-http")
                .enable_all()
                .build()
                .context("Failed to create tokio runtime")?;
            RUNTIME.get_or_init(|| runtime)
        }
    };

    Ok(runtime.block_on(future))
}

/// The shared HTTP client. Only use it inside [`block_on`].
pub(crate) fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| client_builder().build().unwrap_or_default())
}

/// A client that opens a new connection for every request. GameBanana picks
/// a mirror per connection, so asking again on a pooled one gets the same
/// slow mirror. Only use it inside [`block_on`].
fn unpooled_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        client_builder()
            .pool_max_idle_per_host(0)
            .build()
            .unwrap_or_default()
    })
}

fn client_builder() -> reqwest::ClientBuilder {
    // reqwest needs a TLS provider before it builds a client. The app installs
    // one at startup, but library callers and tests may not have.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .read_timeout(STALL_TIMEOUT)
}

/// Download a file from a URL with progress reporting.
///
/// Must be called from a blocking thread (e.g. `gio::spawn_blocking`),
/// NOT from an async context.
pub fn download_file(url: &str, dest: &Path, progress: Option<ProgressFn>) -> Result<()> {
    let mut cb = progress.map(|f| {
        move |downloaded: u64, total: Option<u64>| -> Result<()> {
            f(downloaded, total);
            Ok(())
        }
    });
    download_file_with(
        url,
        dest,
        cb.as_mut()
            .map(|f| f as &mut dyn FnMut(u64, Option<u64>) -> Result<()>),
    )
}

/// Like `download_file` but accepts any `FnMut` without `Send` or `'static` bounds.
/// Use when the callback captures non-Send state on the current blocking thread.
pub fn download_file_with(
    url: &str,
    dest: &Path,
    progress: Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
) -> Result<()> {
    block_on(download_file_async(url, dest, progress))?
}

async fn download_file_async(
    url: &str,
    dest: &Path,
    mut progress: Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
) -> Result<()> {
    let response = fetch_download_response(client(), url).await?;

    let total = response.content_length();

    create_parent_dir(dest)?;

    let mut file = std::fs::File::create(dest)
        .with_context(|| format!("Failed to create {}", dest.display()))?;

    let mut stream = response.bytes_stream();
    let mut downloaded: u64 = 0;

    use std::io::Write;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| stalled_or(err, url, "Error reading response body"))?;
        file.write_all(&chunk)?;
        downloaded += chunk.len() as u64;
        report(&mut progress, downloaded, total)?;
    }

    file.flush()?;
    Ok(())
}

/// Create the directory that will hold `dest`, if it has one.
fn create_parent_dir(dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// Where an interrupted download keeps its bytes, and the validator that
/// proves those bytes still belong to the same remote file.
fn partial_paths(dest: &Path) -> (PathBuf, PathBuf) {
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let mut validator = part.clone();
    validator.push(".validator");
    (PathBuf::from(part), PathBuf::from(validator))
}

/// A header value that identifies one version of a remote file: a strong
/// ETag, else Last-Modified. Both are valid `If-Range` values.
pub(crate) fn response_validator(response: &Response) -> Option<String> {
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    header(reqwest::header::ETAG)
        .filter(|etag| !etag.starts_with("W/"))
        .or_else(|| header(reqwest::header::LAST_MODIFIED))
}

/// Download `url` to `dest`, resuming a previous interrupted attempt when the
/// server supports ranges and the file has not changed since.
///
/// Bytes are written to `dest.part` and renamed to `dest` once complete, so an
/// existing `dest` is always a whole file. Returns the file's validator (see
/// [`response_validator`]) when the server sent one.
///
/// Must be called from a blocking thread (e.g. `gio::spawn_blocking`).
pub fn download_file_resumable(
    url: &str,
    dest: &Path,
    progress: Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
) -> Result<Option<String>> {
    block_on(download_file_resumable_async(url, dest, progress))?
}

async fn download_file_resumable_async(
    url: &str,
    dest: &Path,
    mut progress: Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
) -> Result<Option<String>> {
    let mut retries = MIRROR_RETRIES;
    let mut client = client();
    loop {
        match download_attempt(client, url, dest, &mut progress, retries > 0).await? {
            Attempt::Done(validator) => return Ok(validator),
            Attempt::SlowMirror => {
                retries -= 1;
                client = unpooled_client();
            }
        }
    }
}

/// How one request for a resumable download ended.
enum Attempt {
    /// The whole file is at `dest`, with this validator.
    Done(Option<String>),
    /// The mirror was too slow; the bytes so far are kept for a resume.
    SlowMirror,
}

async fn download_attempt(
    client: &Client,
    url: &str,
    dest: &Path,
    progress: &mut Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
    may_switch_mirror: bool,
) -> Result<Attempt> {
    use std::io::Write;

    let (part, validator_path) = partial_paths(dest);
    create_parent_dir(dest)?;

    let resume_from = std::fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
    let saved_validator = std::fs::read_to_string(&validator_path).ok();
    let resume = match saved_validator.as_deref() {
        Some(validator) if resume_from > 0 => Some((resume_from, validator.trim())),
        _ => None,
    };

    let response = with_heartbeat(fetch_download_response_from(client, url, resume), || {
        report(progress, resume_from, None)
    })
    .await??;
    let validator = response_validator(&response);
    let resumed = resume.is_some() && response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    // Only a mirror the host redirected to can be swapped by asking again, and
    // only a file that can resume keeps its bytes when we do.
    let may_switch_mirror = may_switch_mirror
        && validator.is_some()
        && (resumed || accepts_ranges(&response))
        && Url::parse(url).is_ok_and(|asked| asked.origin() != response.url().origin());
    let mirror = response.url().host_str().unwrap_or_default().to_owned();

    let (mut file, mut downloaded) = if resumed {
        tracing::info!("Resuming download of {url} from {mirror} at {resume_from} bytes");
        let file = std::fs::OpenOptions::new()
            .append(true)
            .open(&part)
            .with_context(|| format!("Failed to open {}", part.display()))?;
        (file, resume_from)
    } else {
        let file = std::fs::File::create(&part)
            .with_context(|| format!("Failed to create {}", part.display()))?;
        match &validator {
            Some(validator) => std::fs::write(&validator_path, validator)?,
            None => {
                let _ = std::fs::remove_file(&validator_path);
            }
        }
        (file, 0)
    };
    let total = response.content_length().map(|len| len + downloaded);

    let mut stream = response.bytes_stream();
    let mut window_end = tokio::time::Instant::now() + SPEED_WINDOW;
    let mut window_start_bytes = downloaded;
    loop {
        if tokio::time::Instant::now() >= window_end {
            let window_bytes = downloaded - window_start_bytes;
            if may_switch_mirror && too_slow(window_bytes) {
                tracing::info!(
                    "{mirror} sent only {window_bytes} bytes of {url} in {} seconds, asking for another mirror",
                    SPEED_WINDOW.as_secs()
                );
                file.flush()?;
                return Ok(Attempt::SlowMirror);
            }
            window_end += SPEED_WINDOW;
            window_start_bytes = downloaded;
        }
        // Stop waiting at the end of the window, so a slow mirror is noticed
        // even between chunks. Waiting for the next chunk can be cancelled.
        let next = tokio::time::timeout_at(
            window_end,
            with_heartbeat(stream.next(), || report(progress, downloaded, total)),
        )
        .await;
        let Ok(next) = next else { continue };
        let Some(chunk) = next? else { break };
        let chunk = chunk.map_err(|err| stalled_or(err, url, "Error reading response body"))?;
        file.write_all(&chunk)?;
        downloaded += chunk.len() as u64;
        report(progress, downloaded, total)?;
    }
    file.flush()?;
    drop(file);

    std::fs::rename(&part, dest)
        .with_context(|| format!("Failed to finish download to {}", dest.display()))?;
    let _ = std::fs::remove_file(&validator_path);
    Ok(Attempt::Done(validator))
}

/// Whether a mirror that sent `window_bytes` in one [`SPEED_WINDOW`] is too
/// slow to keep. [`SLOW_WINDOW_BYTES`] itself is fast enough.
fn too_slow(window_bytes: u64) -> bool {
    window_bytes < SLOW_WINDOW_BYTES
}

/// Whether the server says it can send part of the file.
fn accepts_ranges(response: &Response) -> bool {
    response
        .headers()
        .get(reqwest::header::ACCEPT_RANGES)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("bytes"))
}

/// Await `future`, calling `beat` every [`HEARTBEAT`] until it is ready. An
/// error from `beat` drops the future and is returned instead.
async fn with_heartbeat<T>(
    future: impl Future<Output = T>,
    mut beat: impl FnMut() -> Result<()>,
) -> Result<T> {
    let mut future = std::pin::pin!(future);
    loop {
        match tokio::time::timeout(HEARTBEAT, future.as_mut()).await {
            Ok(output) => return Ok(output),
            Err(_) => beat()?,
        }
    }
}

fn report(
    progress: &mut Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
    downloaded: u64,
    total: Option<u64>,
) -> Result<()> {
    match progress {
        Some(progress) => progress(downloaded, total),
        None => Ok(()),
    }
}

/// Say plainly when a transfer stalled; otherwise add `context` to `err`.
fn stalled_or(err: reqwest::Error, url: &str, context: &str) -> anyhow::Error {
    if err.is_timeout() {
        anyhow::anyhow!(
            "The server stopped responding for {} seconds while sending {url}",
            STALL_TIMEOUT.as_secs()
        )
    } else {
        anyhow::Error::new(err).context(context.to_owned())
    }
}

/// Ask the server which version of `url` it currently serves (see
/// [`response_validator`]) without downloading it. Returns `None` when the
/// server does not say, or answers with a web page instead of the file.
pub fn remote_validator(url: &str) -> Result<Option<String>> {
    let response = block_on(head_file(url))??;
    Ok(response.as_ref().and_then(response_validator))
}

/// Ask the server how large the file at `url` is without downloading it.
pub fn remote_size(url: &str) -> Result<Option<u64>> {
    let response = block_on(head_file(url))??;
    Ok(response.and_then(|response| {
        response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()?.parse().ok())
            .filter(|&len: &u64| len > 0)
    }))
}

/// HEAD `url`. Returns `None` when the server answers with a web page
/// instead of the file.
async fn head_file(url: &str) -> Result<Option<Response>> {
    let response = client()
        .head(url)
        .timeout(HEAD_TIMEOUT)
        .send()
        .await
        .with_context(|| format!("Failed to HEAD {url}"))?;
    if !response.status().is_success() {
        anyhow::bail!("HTTP error {} for {url}", response.status());
    }
    if response_is_html(&response) {
        return Ok(None);
    }
    Ok(Some(response))
}

/// Remove a finished download together with any partial leftovers.
pub fn remove_download(dest: &Path) {
    let (part, validator) = partial_paths(dest);
    for path in [dest, part.as_path(), validator.as_path()] {
        let _ = std::fs::remove_file(path);
    }
}

async fn fetch_download_response(client: &Client, url: &str) -> Result<Response> {
    fetch_download_response_from(client, url, None).await
}

/// GET `url`, asking to continue at `resume.0` if the file still matches the
/// validator `resume.1` (the server answers 206 to resume, or 200 with the
/// whole file when it changed or ranges are unsupported).
async fn fetch_download_response_from(
    client: &Client,
    url: &str,
    resume: Option<(u64, &str)>,
) -> Result<Response> {
    let mut request = client.get(url);
    if let Some((offset, validator)) = resume {
        request = request
            .header(reqwest::header::RANGE, format!("bytes={offset}-"))
            .header(reqwest::header::IF_RANGE, validator);
    }
    let response = request
        .send()
        .await
        .map_err(|err| stalled_or(err, url, &format!("Failed to GET {url}")))?;

    if resume.is_some() && response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        // The partial file is not a prefix of the remote file; start over.
        return Box::pin(fetch_download_response_from(client, url, None)).await;
    }

    if !response.status().is_success() {
        return http_error(response, url).await;
    }

    if response_is_html(&response)
        && let Some(file_id) = gamebanana_file_id_from_url(response.url())
    {
        unsupported_gamebanana_file_download::<Response>(file_id)?;
    }

    if response_is_html(&response) {
        anyhow::bail!(
            "Server returned HTML instead of a file for {url}. The download link may be broken"
        );
    }

    Ok(response)
}

async fn http_error<T>(response: Response, url: &str) -> Result<T> {
    let status = response.status();
    let body = response
        .text()
        .await
        .unwrap_or_else(|_| String::from("<response body unavailable>"));
    let body = body.trim();
    let snippet = if body.is_empty() {
        String::from("<empty response body>")
    } else {
        body.chars().take(200).collect()
    };
    anyhow::bail!("HTTP error {} for {url}: {snippet}", status)
}

fn response_is_html(response: &Response) -> bool {
    response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|content_type| content_type.starts_with("text/html"))
}

fn gamebanana_file_id_from_url(url: &Url) -> Option<u64> {
    let segments: Vec<_> = url.path_segments()?.collect();
    match segments.as_slice() {
        ["dl", file_id] => file_id.parse().ok(),
        _ => None,
    }
}

fn unsupported_gamebanana_file_download<T>(file_id: u64) -> Result<T> {
    anyhow::bail!(
        "GameBanana file pages do not expose a supported headless download path for file {file_id}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external::test_http::{Reply, Request, serve};

    const BODY: &[u8] = b"0123456789";

    fn init() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }

    #[test]
    fn a_client_builds_before_anything_installed_a_tls_provider() {
        // nextest gives each test its own process, so nothing installed one.
        client_builder().build().unwrap();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    }

    /// Serves BODY with a strong ETag and honors `Range` + `If-Range`.
    fn ranged_file(request: &Request, etag: &'static str) -> Reply {
        let range_start = request
            .header("Range")
            .and_then(|range| range.strip_prefix("bytes="))
            .and_then(|range| range.trim_end_matches('-').parse::<usize>().ok());
        let if_range_ok = request.header("If-Range").is_none_or(|value| value == etag);
        match range_start {
            Some(start) if start >= BODY.len() => {
                Reply::ok(Vec::new()).status("416 Range Not Satisfiable")
            }
            Some(start) if if_range_ok => Reply::ok(&BODY[start..])
                .status("206 Partial Content")
                .header("ETag", etag),
            _ => Reply::ok(BODY).header("ETag", etag),
        }
    }

    fn seed_partial(dest: &Path, bytes: &[u8], validator: Option<&str>) {
        let (part, validator_path) = partial_paths(dest);
        std::fs::write(part, bytes).unwrap();
        if let Some(validator) = validator {
            std::fs::write(validator_path, validator).unwrap();
        }
    }

    #[test]
    fn resumable_download_continues_a_matching_partial_file() {
        init();
        let (base, log) = serve(|request| ranged_file(request, "\"v1\""));
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");
        seed_partial(&dest, b"01234", Some("\"v1\""));

        let mut first_progress = None;
        let mut progress = |downloaded: u64, total: Option<u64>| {
            first_progress.get_or_insert((downloaded, total));
            Ok(())
        };
        let validator =
            download_file_resumable(&format!("{base}/file"), &dest, Some(&mut progress)).unwrap();

        assert_eq!(std::fs::read(&dest).unwrap(), BODY);
        assert_eq!(validator.as_deref(), Some("\"v1\""));
        assert_eq!(first_progress, Some((10, Some(10))));
        let (part, validator_path) = partial_paths(&dest);
        assert!(!part.exists() && !validator_path.exists());
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_empty_partial_file_starts_over_without_asking_for_a_range() {
        init();
        let ranges = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = ranges.clone();
        let (base, _) = serve(move |request| {
            seen.lock()
                .unwrap()
                .push(request.header("Range").map(str::to_owned));
            ranged_file(request, "\"v1\"")
        });
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");
        seed_partial(&dest, b"", Some("\"v1\""));

        download_file_resumable(&format!("{base}/file"), &dest, None).unwrap();

        assert_eq!(std::fs::read(&dest).unwrap(), BODY);
        assert_eq!(*ranges.lock().unwrap(), [None]);
    }

    #[test]
    fn a_mirror_is_slow_only_below_the_window_minimum() {
        assert!(too_slow(0));
        assert!(too_slow(SLOW_WINDOW_BYTES - 1));
        assert!(!too_slow(SLOW_WINDOW_BYTES));
    }

    /// Long enough to look slow, short enough not to count as a stall.
    const TRICKLE_PAUSE: std::time::Duration = std::time::Duration::from_millis(700);

    /// Serves BODY slowly: two bytes, then a pause. Honors ranges when
    /// `ranges` is set, and says so with `Accept-Ranges`.
    fn trickle(request: &Request, ranges: bool) -> Reply {
        let start = request
            .header("Range")
            .filter(|_| ranges && request.header("If-Range") == Some("\"v1\""))
            .and_then(|range| range.strip_prefix("bytes="))
            .and_then(|range| range.trim_end_matches('-').parse::<usize>().ok())
            .unwrap_or(0);
        let mut reply = Reply::ok(&BODY[start..])
            .header("ETag", "\"v1\"")
            .pause_after(2, TRICKLE_PAUSE);
        if start > 0 {
            reply = reply.status("206 Partial Content");
        }
        if ranges {
            reply = reply.header("Accept-Ranges", "bytes");
        }
        reply
    }

    type RequestLog<T> = std::sync::Arc<std::sync::Mutex<Vec<T>>>;

    /// A host that redirects `/file` to `slow_path` on a mirror for the first
    /// `slow_times` requests, then to a fast mirror path. Returns the host's
    /// URL for the file, the mirror's request log and the `Range` headers the
    /// fast path got.
    fn mirrored_file(
        slow_path: &'static str,
        slow_times: usize,
    ) -> (String, RequestLog<String>, RequestLog<Option<String>>) {
        let ranges = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let fast_ranges = ranges.clone();
        let (mirror, mirror_log) = serve(move |request| match request.path.as_str() {
            "/fast" => {
                fast_ranges
                    .lock()
                    .unwrap()
                    .push(request.header("Range").map(str::to_owned));
                ranged_file(request, "\"v1\"").header("Accept-Ranges", "bytes")
            }
            "/slow" => trickle(request, true),
            "/stall" => ranged_file(request, "\"v1\"")
                .header("Accept-Ranges", "bytes")
                .pause_after(1, STALL_TIMEOUT * 3),
            _ => trickle(request, false),
        });
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let (host, _) = serve(move |_| {
            let path = if asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < slow_times {
                slow_path
            } else {
                "/fast"
            };
            Reply::ok(Vec::new())
                .status("302 Found")
                .header("Location", format!("{mirror}{path}"))
        });
        (format!("{host}/file"), mirror_log, ranges)
    }

    #[test]
    fn a_slow_mirror_is_swapped_for_another_and_the_download_resumes() {
        init();
        let (url, mirror_log, ranges) = mirrored_file("/slow", 1);
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");

        let (validator, logs) =
            crate::test_log::capture_logs(|| download_file_resumable(&url, &dest, None));

        assert_eq!(validator.unwrap().as_deref(), Some("\"v1\""));
        assert_eq!(std::fs::read(&dest).unwrap(), BODY);
        assert_eq!(*mirror_log.lock().unwrap(), ["GET /slow", "GET /fast"]);
        // The fast mirror only sent what the slow one had not.
        assert_eq!(*ranges.lock().unwrap(), [Some("bytes=2-".to_owned())]);
        assert!(
            logs.contains("asking for another mirror"),
            "logs were: {logs}"
        );
    }

    #[test]
    fn another_mirror_that_stops_responding_still_fails() {
        // The client for other mirrors keeps the stall timeout of the shared one.
        init();
        let (url, mirror_log, _) = mirrored_file("/stall", usize::MAX);
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");

        let err = download_file_resumable(&url, &dest, None).unwrap_err();

        assert!(err.to_string().contains("stopped responding"), "{err:#}");
        assert_eq!(mirror_log.lock().unwrap().len(), MIRROR_RETRIES + 1);
    }

    #[test]
    fn a_mirror_that_stays_slow_is_kept_after_a_few_tries() {
        init();
        let (url, mirror_log, _) = mirrored_file("/slow", usize::MAX);
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");

        download_file_resumable(&url, &dest, None).unwrap();

        assert_eq!(std::fs::read(&dest).unwrap(), BODY);
        assert_eq!(mirror_log.lock().unwrap().len(), MIRROR_RETRIES + 1);
    }

    #[test]
    fn a_slow_download_that_cannot_resume_or_was_not_redirected_keeps_going() {
        init();
        let tmp = tempfile::tempdir().unwrap();

        // The mirror does not take ranges, so asking again would start over.
        let (url, mirror_log, _) = mirrored_file("/slow-no-ranges", 1);
        let no_ranges = tmp.path().join("no-ranges.7z");
        download_file_resumable(&url, &no_ranges, None).unwrap();
        assert_eq!(std::fs::read(&no_ranges).unwrap(), BODY);
        assert_eq!(*mirror_log.lock().unwrap(), ["GET /slow-no-ranges"]);

        // Asking the same server again would get the same server.
        let (direct, direct_log) = serve(|request| trickle(request, true));
        let not_redirected = tmp.path().join("direct.7z");
        download_file_resumable(&format!("{direct}/file"), &not_redirected, None).unwrap();
        assert_eq!(std::fs::read(&not_redirected).unwrap(), BODY);
        assert_eq!(direct_log.lock().unwrap().len(), 1);
    }

    #[test]
    fn resumable_download_restarts_when_the_remote_file_changed() {
        init();
        let (base, _) = serve(|request| ranged_file(request, "\"v2\""));
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");
        seed_partial(&dest, b"xxxxx", Some("\"v1\""));

        download_file_resumable(&format!("{base}/file"), &dest, None).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), BODY);
    }

    #[test]
    fn resumable_download_restarts_without_a_validator_or_after_416() {
        init();
        let (base, log) = serve(|request| ranged_file(request, "\"v1\""));
        let tmp = tempfile::tempdir().unwrap();

        let no_validator = tmp.path().join("a.7z");
        seed_partial(&no_validator, b"xxxxx", None);
        download_file_resumable(&format!("{base}/a"), &no_validator, None).unwrap();
        assert_eq!(std::fs::read(&no_validator).unwrap(), BODY);

        let oversized = tmp.path().join("b.7z");
        seed_partial(&oversized, b"012345678901", Some("\"v1\""));
        download_file_resumable(&format!("{base}/b"), &oversized, None).unwrap();
        assert_eq!(std::fs::read(&oversized).unwrap(), BODY);
        // One request for the first file; a 416 and a full retry for the second.
        assert_eq!(log.lock().unwrap().len(), 3);

        remove_download(&oversized);
        assert!(!oversized.exists());
    }

    #[test]
    fn head_checks_report_validators_and_sizes() {
        init();
        let (base, _) = serve(|request| match request.path.as_str() {
            "/etag" => Reply::ok(BODY).header("ETag", "\"abc\""),
            "/weak" => Reply::ok(BODY)
                .header("ETag", "W/\"weak\"")
                .header("Last-Modified", "Sun, 20 Sep 2026 09:27:45 GMT"),
            "/page" => Reply::ok("<html></html>").header("Content-Type", "text/html"),
            _ => Reply::ok(Vec::new()).status("404 Not Found"),
        });

        assert_eq!(
            remote_validator(&format!("{base}/etag"))
                .unwrap()
                .as_deref(),
            Some("\"abc\"")
        );
        assert_eq!(
            remote_validator(&format!("{base}/weak"))
                .unwrap()
                .as_deref(),
            Some("Sun, 20 Sep 2026 09:27:45 GMT")
        );
        assert_eq!(remote_validator(&format!("{base}/page")).unwrap(), None);
        assert!(remote_validator(&format!("{base}/missing")).is_err());

        assert_eq!(remote_size(&format!("{base}/etag")).unwrap(), Some(10));
        assert_eq!(remote_size(&format!("{base}/page")).unwrap(), None);
        assert!(remote_size(&format!("{base}/missing")).is_err());
    }

    /// A local URL that refuses connections.
    fn unreachable_url() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        drop(listener);
        url
    }

    #[test]
    fn requests_report_unreachable_servers() {
        init();
        let url = unreachable_url();
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");

        for error in [
            remote_validator(&url).unwrap_err(),
            remote_size(&url).unwrap_err(),
        ] {
            assert_eq!(error.to_string(), format!("Failed to HEAD {url}"));
        }
        let error = download_file_resumable(&url, &dest, None).unwrap_err();
        assert_eq!(error.to_string(), format!("Failed to GET {url}"));
        assert!(!dest.exists());
    }

    #[test]
    fn download_reports_http_errors_and_web_pages() {
        init();
        let (base, _) = serve(|request| match request.path.as_str() {
            "/dl/1388911" => Reply::ok("<html></html>").header("Content-Type", "text/html"),
            "/page" => {
                Reply::ok("<html></html>").header("Content-Type", "text/html; charset=utf-8")
            }
            "/truncated" => Reply::ok("partial")
                .status("500 Internal Server Error")
                .claim_length(100),
            _ => Reply::ok("  \n").status("404 Not Found"),
        });
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");
        let error = |path: &str| {
            download_file(&format!("{base}{path}"), &dest, None)
                .unwrap_err()
                .to_string()
        };

        assert_eq!(
            error("/missing"),
            format!("HTTP error 404 Not Found for {base}/missing: <empty response body>")
        );
        assert_eq!(
            error("/truncated"),
            format!(
                "HTTP error 500 Internal Server Error for {base}/truncated: <response body unavailable>"
            )
        );
        assert_eq!(
            error("/dl/1388911"),
            "GameBanana file pages do not expose a supported headless download path for file 1388911"
        );
        assert_eq!(
            error("/page"),
            format!(
                "Server returned HTML instead of a file for {base}/page. The download link may be broken"
            )
        );
        assert!(!dest.exists());
    }

    #[test]
    fn download_reports_progress_and_drops_stale_validators() {
        init();
        // No ETag or Last-Modified, so nothing identifies this version.
        let (base, _) = serve(|_| Reply::ok(BODY));
        let tmp = tempfile::tempdir().unwrap();

        let plain = tmp.path().join("nested/plain.7z");
        let reports = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = reports.clone();
        let progress: ProgressFn =
            Box::new(move |done, total| sink.lock().unwrap().push((done, total)));
        download_file(&format!("{base}/file"), &plain, Some(progress)).unwrap();
        assert_eq!(std::fs::read(&plain).unwrap(), BODY);
        assert_eq!(reports.lock().unwrap().last(), Some(&(10, Some(10))));

        let resumable = tmp.path().join("resumable.7z");
        let (_, validator) = partial_paths(&resumable);
        std::fs::write(&validator, "\"old\"").unwrap();
        assert_eq!(
            download_file_resumable(&format!("{base}/file"), &resumable, None).unwrap(),
            None
        );
        assert_eq!(std::fs::read(&resumable).unwrap(), BODY);
        assert!(!validator.exists());
    }

    #[test]
    fn download_reports_destination_that_cannot_be_written() {
        init();
        let (base, _) = serve(|_| Reply::ok(BODY));
        let tmp = tempfile::tempdir().unwrap();
        // An existing directory cannot be replaced by the downloaded file.
        let dest = tmp.path().join("taken");
        std::fs::create_dir_all(&dest).unwrap();

        let error = download_file(&format!("{base}/file"), &dest, None).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!("Failed to create {}", dest.display())
        );
    }

    #[test]
    fn create_parent_dir_handles_rootless_and_blocked_destinations() {
        let tmp = tempfile::tempdir().unwrap();
        create_parent_dir(Path::new("/")).unwrap();

        let dest = tmp.path().join("a/b/file.7z");
        create_parent_dir(&dest).unwrap();
        assert!(tmp.path().join("a/b").is_dir());

        let blocker = tmp.path().join("blocker");
        std::fs::write(&blocker, b"file").unwrap();
        assert!(create_parent_dir(&blocker.join("dir/file.7z")).is_err());
    }

    #[test]
    fn resumable_download_reports_an_unusable_partial_file() {
        init();
        // Always resume, so the partial path is opened for appending.
        let (base, _) = serve(|request| match request.header("Range") {
            Some(_) => Reply::ok(&BODY[5..])
                .status("206 Partial Content")
                .header("ETag", "\"v1\""),
            None => Reply::ok(BODY).header("ETag", "\"v1\""),
        });
        let tmp = tempfile::tempdir().unwrap();

        // A directory where the partial file should be cannot be appended to...
        let resumed = tmp.path().join("resumed.7z");
        let (part, validator) = partial_paths(&resumed);
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("entry"), b"keeps the directory non-empty").unwrap();
        std::fs::write(validator, "\"v1\"").unwrap();
        let error = download_file_resumable(&format!("{base}/file"), &resumed, None).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Failed to open {}", part.display())
        );

        // ...nor replaced when starting over.
        let fresh = tmp.path().join("fresh.7z");
        let (part, _) = partial_paths(&fresh);
        std::fs::create_dir_all(&part).unwrap();
        let error = download_file_resumable(&format!("{base}/file"), &fresh, None).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Failed to create {}", part.display())
        );
    }

    #[test]
    fn resumable_download_keeps_the_partial_file_when_it_cannot_finish() {
        init();
        let (base, _) = serve(|request| ranged_file(request, "\"v1\""));
        let tmp = tempfile::tempdir().unwrap();
        // The finished file cannot replace an existing directory.
        let dest = tmp.path().join("taken.7z");
        std::fs::create_dir_all(&dest).unwrap();

        let error = download_file_resumable(&format!("{base}/file"), &dest, None).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!("Failed to finish download to {}", dest.display())
        );
        let (part, validator) = partial_paths(&dest);
        assert_eq!(std::fs::read(part).unwrap(), BODY);
        assert_eq!(std::fs::read_to_string(validator).unwrap(), "\"v1\"");
    }

    #[test]
    fn gamebanana_file_id_from_url_parses_dl_link() {
        let url = Url::parse("https://gamebanana.com/dl/1388911").unwrap();
        assert_eq!(gamebanana_file_id_from_url(&url), Some(1388911));
    }

    #[test]
    fn gamebanana_file_id_from_url_rejects_non_dl() {
        let url = Url::parse("https://gamebanana.com/mods/452445").unwrap();
        assert_eq!(gamebanana_file_id_from_url(&url), None);
    }

    #[test]
    fn gamebanana_mod_id_from_url_is_not_supported() {
        let url = Url::parse("https://gamebanana.com/mods/download/452445").unwrap();
        assert_eq!(gamebanana_file_id_from_url(&url), None);
    }

    #[test]
    fn gamebanana_file_download_is_unsupported() {
        let err = unsupported_gamebanana_file_download::<()>(1388911)
            .unwrap_err()
            .to_string();

        assert!(err.contains("supported headless download path"));
    }
    #[test]
    fn a_server_that_never_answers_fails_instead_of_hanging() {
        init();
        let (base, _) = serve(|_| {
            std::thread::sleep(STALL_TIMEOUT * 3);
            Reply::ok(BODY)
        });
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");
        let url = format!("{base}/file");

        let started = std::time::Instant::now();
        let err = download_file_resumable(&url, &dest, None).unwrap_err();

        let elapsed = started.elapsed();
        assert!(elapsed < STALL_TIMEOUT * 3, "{elapsed:?}");
        assert_eq!(
            err.to_string(),
            format!("The server stopped responding for 1 seconds while sending {url}")
        );
        assert!(!dest.exists());
    }

    #[test]
    fn a_download_that_stalls_midway_fails_and_keeps_its_bytes_for_a_resume() {
        init();
        let (base, _) = serve(|_| {
            Reply::ok(BODY)
                .header("ETag", "\"v1\"")
                .pause_after(4, STALL_TIMEOUT * 3)
        });
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");
        let url = format!("{base}/file");

        let mut beats = Vec::new();
        let mut progress = |downloaded: u64, total: Option<u64>| {
            beats.push((downloaded, total));
            Ok(())
        };
        let err = download_file_resumable(&url, &dest, Some(&mut progress)).unwrap_err();

        assert!(err.to_string().contains("stopped responding"), "{err:#}");
        let (part, _) = partial_paths(&dest);
        assert_eq!(std::fs::read(part).unwrap(), &BODY[..4]);
        // While nothing arrives, progress repeats the last count.
        assert!(beats.len() > 2, "{beats:?}");
        assert!(beats.iter().all(|beat| *beat == (4, Some(10))), "{beats:?}");
    }

    #[test]
    fn plain_downloads_also_fail_when_the_server_stalls() {
        init();
        let (base, _) = serve(|_| Reply::ok(BODY).pause_after(4, STALL_TIMEOUT * 3));
        let tmp = tempfile::tempdir().unwrap();
        let err =
            download_file(&format!("{base}/file"), &tmp.path().join("file"), None).unwrap_err();
        assert!(err.to_string().contains("stopped responding"), "{err:#}");
    }

    #[test]
    fn cancelling_stops_a_download_that_receives_nothing() {
        init();
        let (base, _) = serve(|_| {
            std::thread::sleep(STALL_TIMEOUT * 3);
            Reply::ok(BODY)
        });
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");
        seed_partial(&dest, b"01", Some("\"v1\""));

        let mut seen = None;
        let mut progress = |downloaded: u64, total: Option<u64>| {
            seen = Some((downloaded, total));
            anyhow::bail!("cancelled")
        };
        let started = std::time::Instant::now();
        let err = download_file_resumable(&format!("{base}/file"), &dest, Some(&mut progress))
            .unwrap_err();

        assert_eq!(err.to_string(), "cancelled");
        // The server answers after 3 stall timeouts. The cancel comes at the first
        // heartbeat, so a slow, busy machine still stops well before that.
        let elapsed = started.elapsed();
        assert!(elapsed < STALL_TIMEOUT * 3, "{elapsed:?}");
        // Before the answer, progress counts the kept bytes with no total.
        assert_eq!(seen, Some((2, None)));
    }

    #[test]
    fn a_cut_off_body_keeps_its_bytes_and_says_what_failed() {
        init();
        let (base, _) = serve(|_| Reply::ok("0123").claim_length(10));
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("file.7z");

        let err = download_file_resumable(&format!("{base}/file"), &dest, None).unwrap_err();

        assert_eq!(err.to_string(), "Error reading response body");
        let (part, _) = partial_paths(&dest);
        assert_eq!(std::fs::read(part).unwrap(), b"0123");
    }
}
