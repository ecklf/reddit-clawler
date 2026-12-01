//! Archive submissions are normalized into the existing Reddit media pipeline.
use super::{api_types::reddit::submitted_response::*, RedditClient, RedditProviderError};
use crate::{
    cli::{CliRedditCommand, CliSharedOptions, LookupSource, RedditCategoryFilter},
    http::RequestBuilderExt,
    utils::state::SharedState,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::sync::Mutex;

const ARCTIC_SHIFT: &str = "https://arctic-shift.photon-reddit.com/api/posts/search";
const ARCHIVE_PAGE_DELAY: Duration = Duration::from_secs(2);
const TIMEOUT_RETRY_BASE: Duration = Duration::from_secs(5);
const MAX_TIMEOUT_RETRIES: u32 = 3;

#[derive(Clone, Copy)]
enum LookupKind {
    User,
    Subreddit,
    Search,
}

#[derive(Deserialize)]
struct ArchiveResponse {
    data: Vec<Value>,
}

fn archive_error(message: impl Into<String>) -> RedditProviderError {
    RedditProviderError::Archive(message.into())
}

impl RedditClient {
    pub async fn get_user_submissions(
        &self,
        client: &wreq::Client,
        state: &Arc<Mutex<SharedState>>,
        cmd: &CliRedditCommand,
        options: &CliSharedOptions,
    ) -> Result<Vec<RedditSubmittedResponse>, RedditProviderError> {
        self.lookup(client, state, cmd, options, LookupKind::User)
            .await
    }

    pub async fn get_subreddit_submissions(
        &self,
        client: &wreq::Client,
        state: &Arc<Mutex<SharedState>>,
        cmd: &CliRedditCommand,
        options: &CliSharedOptions,
    ) -> Result<Vec<RedditSubmittedResponse>, RedditProviderError> {
        self.lookup(client, state, cmd, options, LookupKind::Subreddit)
            .await
    }

    pub async fn get_search_submissions(
        &self,
        client: &wreq::Client,
        state: &Arc<Mutex<SharedState>>,
        cmd: &CliRedditCommand,
        options: &CliSharedOptions,
    ) -> Result<Vec<RedditSubmittedResponse>, RedditProviderError> {
        self.lookup(client, state, cmd, options, LookupKind::Search)
            .await
    }

    async fn lookup(
        &self,
        client: &wreq::Client,
        state: &Arc<Mutex<SharedState>>,
        cmd: &CliRedditCommand,
        options: &CliSharedOptions,
        kind: LookupKind,
    ) -> Result<Vec<RedditSubmittedResponse>, RedditProviderError> {
        state.lock().await.reddit_lookup_succeeded = false;
        let archives = options.sources.contains(&LookupSource::ArcticShift);
        if archives && cmd.category != RedditCategoryFilter::New {
            return Err(archive_error("archive lookups require --category new"));
        }
        if matches!(kind, LookupKind::Search)
            && options.sources.contains(&LookupSource::ArcticShift)
            && options
                .archive_subreddit
                .as_deref()
                .is_none_or(str::is_empty)
        {
            return Err(archive_error(
                "Arctic Shift keyword search requires --archive-subreddit",
            ));
        }
        let mut responses = Vec::new();
        if options.sources.contains(&LookupSource::Reddit) {
            let result = match kind {
                LookupKind::User => {
                    self.get_user_reddit_submissions(client, state, cmd, options)
                        .await
                }
                LookupKind::Subreddit => {
                    self.get_subreddit_reddit_submissions(client, state, cmd, options)
                        .await
                }
                LookupKind::Search => {
                    self.get_search_reddit_submissions(client, state, cmd, options)
                        .await
                }
            };
            let (reddit_responses, succeeded) =
                reddit_lookup_result(result, archives && options.external_limit != Some(0))?;
            responses = reddit_responses;
            state.lock().await.reddit_lookup_succeeded = succeeded;
        }
        if archives {
            responses.extend(
                fetch_archive(
                    client,
                    ARCTIC_SHIFT,
                    LookupSource::ArcticShift,
                    kind,
                    cmd,
                    options,
                )
                .await?,
            );
        }
        deduplicate(&mut responses);
        Ok(responses)
    }
}

fn reddit_lookup_result(
    result: Result<Vec<RedditSubmittedResponse>, RedditProviderError>,
    archive_fallback: bool,
) -> Result<(Vec<RedditSubmittedResponse>, bool), RedditProviderError> {
    match result {
        Ok(responses) => Ok((responses, true)),
        Err(error) if archive_fallback => {
            eprintln!("Warning: Reddit lookup failed: {error}. Continuing with selected archive sources; Reddit results are unavailable.");
            Ok((Vec::new(), false))
        }
        Err(error) => Err(error),
    }
}

fn deduplicate(responses: &mut Vec<RedditSubmittedResponse>) {
    let mut seen = HashSet::new();
    for response in responses.iter_mut() {
        response
            .data
            .children
            .retain(|child| seen.insert(child.data.id.clone()));
    }
    responses.retain(|response| !response.data.children.is_empty());
}

fn archive_url(
    endpoint: &str,
    kind: LookupKind,
    cmd: &CliRedditCommand,
    options: &CliSharedOptions,
    before: Option<i64>,
) -> Result<url::Url, RedditProviderError> {
    let mut url = url::Url::parse(endpoint).map_err(|e| archive_error(e.to_string()))?;
    let mut query = url.query_pairs_mut();
    query.append_pair("sort", "desc");
    query.append_pair("limit", "100");
    match kind {
        LookupKind::User => {
            query.append_pair("author", cmd.resource.trim_start_matches("u/"));
        }
        LookupKind::Subreddit => {
            query.append_pair("subreddit", cmd.resource.trim_start_matches("r/"));
        }
        LookupKind::Search => {
            query.append_pair("query", &cmd.resource);
            if let Some(subreddit) = &options.archive_subreddit {
                query.append_pair("subreddit", subreddit.trim_start_matches("r/"));
            }
        }
    }
    if let Some(before) = before {
        query.append_pair("before", &before.to_string());
    }
    drop(query);
    Ok(url)
}

async fn fetch_archive(
    client: &wreq::Client,
    endpoint: &str,
    source: LookupSource,
    kind: LookupKind,
    cmd: &CliRedditCommand,
    options: &CliSharedOptions,
) -> Result<Vec<RedditSubmittedResponse>, RedditProviderError> {
    let mut responses = Vec::new();
    let mut before = None;
    let mut pages = 0;
    loop {
        if options.external_limit.is_some_and(|limit| pages >= limit) {
            break;
        }
        if pages > 0 {
            tokio::time::sleep(ARCHIVE_PAGE_DELAY).await;
        }
        let url = archive_url(endpoint, kind, cmd, options, before)?;
        let page = fetch_archive_page(
            client,
            &url,
            source,
            pages + 1,
            options.verbose,
            TIMEOUT_RETRY_BASE,
        )
        .await?;
        pages += 1;
        let count = page.data.len();
        if count == 0 {
            break;
        }
        let mut children = Vec::new();
        for post in page.data {
            children.push(RedditSubmittedChild {
                kind: Some("t3".into()),
                data: normalize_post(post)?,
            });
        }
        let oldest = children
            .iter()
            .map(|c| c.data.created_utc.timestamp())
            .min()
            .unwrap();
        responses.push(RedditSubmittedResponse {
            kind: Some("Listing".into()),
            data: Data {
                children,
                ..Data::default()
            },
        });
        if options.verbose {
            eprintln!("{source:?}: fetched archive page {pages} ({count} posts)");
        }
        if count < 100 || options.external_limit.is_some_and(|limit| pages >= limit) {
            break;
        }
        // Overlap the boundary second, deduplicating IDs afterwards. Never silently
        // skip posts that share a timestamp with the last item of a full page.
        let next = oldest + 1;
        if before.is_some_and(|previous| next >= previous) {
            return Err(archive_error(format!(
                "{source:?}: timestamp pagination stalled; narrow the lookup"
            )));
        }
        before = Some(next);
    }
    Ok(responses)
}

async fn fetch_archive_page(
    client: &wreq::Client,
    url: &url::Url,
    source: LookupSource,
    page: u32,
    verbose: bool,
    retry_base: Duration,
) -> Result<ArchiveResponse, RedditProviderError> {
    let mut retries = 0;
    loop {
        let response = client
            .get(url.as_str())
            .header(wreq::header::ACCEPT, "application/json")
            .send_with_retry()
            .await
            .map_err(|e| archive_error(format!("{source:?}: {e}")))?;
        let status = response.status();
        if status.is_success() {
            return response
                .json()
                .await
                .map_err(|e| archive_error(format!("{source:?}: invalid response: {e}")));
        }
        let server_delay = response
            .headers()
            .get(wreq::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| crate::http::retry_after(value, std::time::SystemTime::now()));
        let detail = response
            .json::<Value>()
            .await
            .ok()
            .and_then(|body| archive_error_detail(&body));
        // Arctic Shift uses 422 for database timeouts as well as validation errors.
        // Retry only its recognized timeout messages, never arbitrary 422s.
        if is_archive_timeout(source, status, detail.as_deref()) && retries < MAX_TIMEOUT_RETRIES {
            let delay = (retry_base * 2_u32.pow(retries)).max(server_delay.unwrap_or_default());
            if delay <= Duration::from_secs(120) {
                retries += 1;
                if verbose {
                    eprintln!("{source:?}: archive page {page} timed out; retry {retries}/{MAX_TIMEOUT_RETRIES} in {}s", delay.as_secs());
                }
                tokio::time::sleep(delay).await;
                continue;
            }
        }
        return Err(archive_error(format!(
            "{source:?}: HTTP {status} on archive page {page}{}",
            detail
                .map(|detail| format!(": {detail}"))
                .unwrap_or_default()
        )));
    }
}

fn is_archive_timeout(
    source: LookupSource,
    status: wreq::StatusCode,
    detail: Option<&str>,
) -> bool {
    if source != LookupSource::ArcticShift || status != wreq::StatusCode::UNPROCESSABLE_ENTITY {
        return false;
    }
    let detail = detail.unwrap_or_default().trim().to_ascii_lowercase();
    matches!(detail.as_str(), "timeout" | "query timed out")
        || detail.starts_with("timeout.")
        || detail.starts_with("query timed out.")
}

// Only expose a bounded JSON error message, never an HTML response or post data.
fn archive_error_detail(body: &Value) -> Option<String> {
    let message = ["message", "error", "detail"].into_iter().find_map(|key| {
        let value = body.get(key)?;
        value.as_str().or_else(|| value.get("message")?.as_str())
    })?;
    let message: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect();
    if message.is_empty() {
        None
    } else {
        Some(message)
    }
}

fn normalize_post(mut post: Value) -> Result<RedditSubmittedChildData, RedditProviderError> {
    let object = post
        .as_object_mut()
        .ok_or_else(|| archive_error("post is not an object"))?;
    let timestamp = object
        .get("created_utc")
        .and_then(Value::as_f64)
        .ok_or_else(|| archive_error("post has no numeric created_utc"))?;
    if !timestamp.is_finite() || chrono::DateTime::from_timestamp(timestamp as i64, 0).is_none() {
        return Err(archive_error("post has an invalid created_utc"));
    }
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| archive_error("post has no id"))?;
    let id = id.strip_prefix("t3_").unwrap_or(id).to_owned();
    object.insert("id".into(), json!(id));
    if !object.get("media").is_some_and(Value::is_object) {
        if let Some(media) = object
            .get("secure_media")
            .filter(|v| v.is_object())
            .cloned()
        {
            object.insert("media".into(), media);
        }
    }
    if !object.get("url").is_some_and(Value::is_string) {
        if let Some(url) = object
            .get("url_overridden_by_dest")
            .filter(|v| v.is_string())
            .cloned()
        {
            object.insert("url".into(), url);
        }
    }
    for key in ["author", "subreddit", "title", "url"] {
        if !object.get(key).is_some_and(Value::is_string) {
            object.insert(key.into(), json!(""));
        }
    }
    if !object.get("ups").is_some_and(Value::is_i64) {
        let score = object.get("score").and_then(Value::as_i64).unwrap_or(0);
        object.insert("ups".into(), json!(score));
    }
    if !object
        .get("is_reddit_media_domain")
        .is_some_and(Value::is_boolean)
    {
        let reddit_media = object
            .get("url")
            .and_then(Value::as_str)
            .and_then(|url| url::Url::parse(url).ok())
            .is_some_and(|url| matches!(url.host_str(), Some("i.redd.it" | "v.redd.it")));
        object.insert("is_reddit_media_domain".into(), json!(reddit_media));
    }
    if !object.get("is_video").is_some_and(Value::is_boolean) {
        let video = object
            .get("media")
            .and_then(|m| m.get("reddit_video"))
            .is_some_and(Value::is_object);
        object.insert("is_video".into(), json!(video));
    }
    if !object.get("media_only").is_some_and(Value::is_boolean) {
        object.insert("media_only".into(), json!(false));
    }
    serde_json::from_value(post).map_err(|e| archive_error(format!("invalid post: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reddit_failures_allow_archive_fallback_without_claiming_reddit_success() {
        for error in [
            RedditProviderError::NotFound,
            RedditProviderError::Suspended,
            RedditProviderError::Forbidden,
            RedditProviderError::TooManyRequests,
            RedditProviderError::GraphQlProfileState("FutureAccessGate".into()),
        ] {
            let (responses, reddit_succeeded) = reddit_lookup_result(Err(error), true).unwrap();
            assert!(responses.is_empty());
            assert!(!reddit_succeeded);
        }
        assert!(matches!(
            reddit_lookup_result(Err(RedditProviderError::NotFound), false),
            Err(RedditProviderError::NotFound)
        ));
        assert!(matches!(
            reddit_lookup_result(Err(RedditProviderError::Forbidden), false),
            Err(RedditProviderError::Forbidden)
        ));
        let (_, reddit_succeeded) = reddit_lookup_result(Ok(Vec::new()), true).unwrap();
        assert!(reddit_succeeded);
    }

    #[test]
    fn only_arctic_shift_422_timeouts_are_retryable() {
        use wreq::StatusCode;
        for message in [
            "Timeout. Maybe slow down a bit",
            "timeout",
            "Query timed out",
            "Query timed out. Try again",
        ] {
            assert!(is_archive_timeout(
                LookupSource::ArcticShift,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(message)
            ));
        }
        for message in [
            None,
            Some("Invalid before parameter"),
            Some("Invalid author: timeout"),
        ] {
            assert!(!is_archive_timeout(
                LookupSource::ArcticShift,
                StatusCode::UNPROCESSABLE_ENTITY,
                message
            ));
        }
        assert!(!is_archive_timeout(
            LookupSource::Reddit,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("Timeout")
        ));
        assert!(!is_archive_timeout(
            LookupSource::ArcticShift,
            StatusCode::FORBIDDEN,
            Some("Timeout")
        ));
        assert_eq!(TIMEOUT_RETRY_BASE, Duration::from_secs(5));
    }

    #[tokio::test]
    async fn timeout_retries_are_bounded_preserve_query_and_honor_retry_after() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        for (source, failures, message, headers, succeeds) in [
            (
                LookupSource::ArcticShift,
                1,
                "Timeout. Maybe slow down a bit",
                "",
                true,
            ),
            (LookupSource::ArcticShift, 3, "Query timed out", "", true),
            (LookupSource::ArcticShift, 4, "Timeout", "", false),
            (
                LookupSource::ArcticShift,
                1,
                "Invalid before parameter",
                "",
                false,
            ),
            (
                LookupSource::ArcticShift,
                1,
                "Timeout",
                "Retry-After: 121\r\n",
                false,
            ),
            (
                LookupSource::ArcticShift,
                1,
                "Timeout",
                "Retry-After: 1\r\n",
                true,
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = url::Url::parse(&format!(
                "http://{}/search?before=123&limit=100",
                listener.local_addr().unwrap()
            ))
            .unwrap();
            let count = failures + usize::from(succeeds);
            let server = tokio::spawn(async move {
                let mut requests = Vec::new();
                for index in 0..count {
                    let (mut stream, _) =
                        tokio::time::timeout(Duration::from_secs(5), listener.accept())
                            .await
                            .unwrap()
                            .unwrap();
                    let mut request = Vec::new();
                    loop {
                        let mut bytes = [0; 1024];
                        let count = stream.read(&mut bytes).await.unwrap();
                        assert!(count > 0);
                        request.extend_from_slice(&bytes[..count]);
                        if request.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    requests.push(String::from_utf8(request).unwrap());
                    let (status, body) = if index < failures {
                        (
                            "422 Unprocessable Entity",
                            json!({"error":message}).to_string(),
                        )
                    } else {
                        ("200 OK", json!({"data":[]}).to_string())
                    };
                    let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len());
                    stream.write_all(reply.as_bytes()).await.unwrap();
                    stream.shutdown().await.unwrap();
                }
                requests
            });
            let client = crate::http::build_client(Arc::new(wreq::cookie::Jar::default())).unwrap();
            let started = std::time::Instant::now();
            let result =
                fetch_archive_page(&client, &url, source, 2, false, Duration::from_millis(1)).await;
            if succeeds {
                assert!(result.unwrap().data.is_empty());
                if headers == "Retry-After: 1\r\n" {
                    assert!(started.elapsed() >= Duration::from_secs(1));
                }
            } else {
                let error = result.err().unwrap().to_string();
                assert!(error.contains("archive page 2"));
                assert!(error.contains(message));
            }
            let requests = server.await.unwrap();
            assert_eq!(requests.len(), count);
            assert!(requests
                .iter()
                .all(|r| r.lines().next() == requests[0].lines().next()));
        }
    }

    #[test]
    fn archive_error_details_are_bounded_and_exclude_unrelated_data() {
        assert_eq!(
            archive_error_detail(&json!({"error":"Invalid before parameter"})),
            Some("Invalid before parameter".into())
        );
        assert_eq!(
            archive_error_detail(&json!({"error":{"message":"Query timed out"}})),
            Some("Query timed out".into())
        );
        assert_eq!(
            archive_error_detail(&json!({"data":[{"title":"not an error"}]})),
            None
        );
        assert_eq!(archive_error_detail(&json!({"message":"\n"})), None);
        assert_eq!(
            archive_error_detail(&json!({"message":"x".repeat(1000)}))
                .unwrap()
                .len(),
            512
        );
    }

    fn command() -> CliRedditCommand {
        CliRedditCommand {
            resource: "name with & symbols".into(),
            category: RedditCategoryFilter::New,
            timeframe: crate::cli::RedditTimeframeFilter::All,
            options: CliSharedOptions {
                external_limit: None,
                sources: vec![LookupSource::ArcticShift],
                archive_subreddit: Some("r/sports".into()),
                concurrency: 1,
                mock: None,
                output: String::new(),
                cookies: None,
                skip: true,
                verbose: false,
                limit: Some(0),
                force: false,
                update: false,
            },
        }
    }

    #[test]
    fn encodes_arctic_shift_queries() {
        let cmd = command();
        let url = archive_url(
            ARCTIC_SHIFT,
            LookupKind::Search,
            &cmd,
            &cmd.options,
            Some(123),
        )
        .unwrap();
        let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(params["query"], cmd.resource);
        assert_eq!(params["limit"], "100");
        assert!(!params.contains_key("size"));
        assert!(!params.contains_key("sort_type"));
        assert!(!params.contains_key("q"));
        assert_eq!(params["subreddit"], "sports");
        assert_eq!(params["before"], "123");
    }

    #[tokio::test]
    async fn rejects_unsupported_archive_options_before_requests() {
        let client = crate::http::build_client(Arc::new(wreq::cookie::Jar::default())).unwrap();
        let state = Arc::new(Mutex::new(SharedState::default()));
        let reddit = RedditClient::default();
        let mut cmd = command();
        cmd.category = RedditCategoryFilter::Top;
        let error = reddit
            .get_user_submissions(&client, &state, &cmd, &cmd.options)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("--category new"));
        cmd.category = RedditCategoryFilter::New;
        cmd.options.archive_subreddit = None;
        let error = reddit
            .get_search_submissions(&client, &state, &cmd, &cmd.options)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("--archive-subreddit"));
    }

    #[tokio::test]
    async fn validation_errors_include_source_page_and_server_reason() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/search", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut bytes = [0; 1024];
                let count = stream.read(&mut bytes).await.unwrap();
                assert!(count > 0);
                request.extend_from_slice(&bytes[..count]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let body = json!({"error":"Invalid before parameter"}).to_string();
            let reply = format!("HTTP/1.1 422 Unprocessable Entity\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            stream.write_all(reply.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        let cmd = command();
        let client = crate::http::build_client(Arc::new(wreq::cookie::Jar::default())).unwrap();
        let error = fetch_archive(
            &client,
            &endpoint,
            LookupSource::ArcticShift,
            LookupKind::User,
            &cmd,
            &cmd.options,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("ArcticShift: HTTP 422"));
        assert!(error.contains("archive page 1: Invalid before parameter"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn archive_pagination_ignores_reddit_limit_and_overlaps_boundary() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let source = LookupSource::ArcticShift;
        for external_limit in [None, Some(0), Some(1), Some(2), Some(3)] {
            let expected_pages = external_limit.unwrap_or(2).min(2) as usize;
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/search", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let first: Vec<_> = (901..=1000)
                    .rev()
                    .map(|time| {
                        json!({
                            "id":format!("post{time}"), "created_utc":time
                        })
                    })
                    .collect();
                let second = vec![
                    json!({"id":"post901", "created_utc":901}),
                    json!({"id":"post900", "created_utc":900}),
                ];
                let mut requests = Vec::new();
                for posts in [first, second].into_iter().take(expected_pages) {
                    let (mut stream, _) =
                        tokio::time::timeout(Duration::from_secs(10), listener.accept())
                            .await
                            .unwrap()
                            .unwrap();
                    let mut request = Vec::new();
                    loop {
                        let mut bytes = [0; 1024];
                        let count = stream.read(&mut bytes).await.unwrap();
                        assert!(count > 0);
                        request.extend_from_slice(&bytes[..count]);
                        if request.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    requests.push(String::from_utf8(request).unwrap());
                    let body = json!({"data":posts}).to_string();
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    stream.write_all(reply.as_bytes()).await.unwrap();
                    stream.shutdown().await.unwrap();
                }
                requests
            });
            let mut cmd = command();
            cmd.options.external_limit = external_limit;
            let client = crate::http::build_client(Arc::new(wreq::cookie::Jar::default())).unwrap();
            let mut responses = fetch_archive(
                &client,
                &endpoint,
                source,
                LookupKind::User,
                &cmd,
                &cmd.options,
            )
            .await
            .unwrap();
            assert_eq!(
                responses.len(),
                expected_pages,
                "--limit 0 must not suppress archive requests"
            );
            deduplicate(&mut responses);
            assert_eq!(
                responses
                    .iter()
                    .map(|r| r.data.children.len())
                    .sum::<usize>(),
                match expected_pages {
                    0 => 0,
                    1 => 100,
                    _ => 101,
                }
            );
            let requests = server.await.unwrap();
            assert_eq!(requests.len(), expected_pages);
            if expected_pages > 0 {
                assert!(!requests[0].contains("before="));
            }
            if expected_pages > 1 {
                assert!(requests[1].contains("before=902"));
            }
            assert!(!requests
                .iter()
                .any(|r| r.to_lowercase().contains("cookie:")));
        }
    }

    #[test]
    fn normalizes_sparse_archive_image() {
        let data = normalize_post(json!({"id":"t3_abc", "created_utc":1700000000,
            "url":"https://i.redd.it/image.jpg", "score":42}))
        .unwrap();
        assert_eq!(data.id, "abc");
        assert_eq!(data.ups, 42);
        assert!(data.is_reddit_media_domain);
        assert_eq!(data.is_video, Some(false));
        let response = RedditSubmittedResponse {
            data: Data {
                children: vec![RedditSubmittedChild {
                    data,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            crate::reddit_parser::RedditPostParser::default()
                .parse(&response)
                .len(),
            1
        );
    }

    #[test]
    fn nullable_video_preview_dimensions_do_not_abort_archive_images() {
        for dimensions in [
            json!({"height":null,"width":null}),
            json!({}),
            json!({"height":480,"width":640}),
        ] {
            let mut preview = json!({
                "fallback_url":"https://v.redd.it/example/preview.mp4",
                "scrubber_media_url":"https://v.redd.it/example/scrubber.mp4",
                "dash_url":"https://v.redd.it/example/DASHPlaylist.mpd",
                "hls_url":"https://v.redd.it/example/HLSPlaylist.m3u8",
                "duration":5,"is_gif":false,"transcoding_status":"completed"
            });
            preview
                .as_object_mut()
                .unwrap()
                .extend(dimensions.as_object().unwrap().clone());
            let data = normalize_post(json!({
                "id":"example","created_utc":1700000000,
                "url":"https://i.redd.it/example.jpg",
                "preview":{"images":[],"enabled":false,"reddit_video_preview":preview}
            }))
            .unwrap();
            let video = data
                .preview
                .as_ref()
                .unwrap()
                .reddit_video_preview
                .as_ref()
                .unwrap();
            assert_eq!(
                video.height,
                dimensions.get("height").and_then(Value::as_i64)
            );
            assert_eq!(video.width, dimensions.get("width").and_then(Value::as_i64));
            assert_eq!(
                video.fallback_url.as_deref(),
                Some("https://v.redd.it/example/preview.mp4")
            );
            let response = RedditSubmittedResponse {
                data: Data {
                    children: vec![RedditSubmittedChild {
                        data,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            let posts = crate::reddit_parser::RedditPostParser::default().parse(&response);
            assert_eq!(posts.len(), 1);
            assert_eq!(posts[0].id, "example");
            assert_eq!(posts[0].url, "https://i.redd.it/example.jpg");
        }
    }

    #[test]
    fn rejects_invalid_archive_records() {
        for post in [
            json!({}),
            json!({"id":"abc", "created_utc":1e30}),
            json!(null),
        ] {
            assert!(normalize_post(post).is_err());
        }
    }

    #[test]
    fn incomplete_oembed_metadata_preserves_post_title_and_media_url() {
        for embed in [
            json!({}),
            json!({"provider_url":"https://www.youtube.com/","version":"1.0"}),
            json!({"title":null,"height":null,"width":null,"html":null,"provider_name":null,"provider_url":null,"version":null}),
            json!({"title":"Embed title","height":480,"width":640,"html":"<iframe></iframe>","provider_name":"YouTube","provider_url":"https://www.youtube.com/","version":"1.0"}),
        ] {
            for media_key in ["media", "secure_media"] {
                let mut post = json!({
                    "id":"example","created_utc":1700000000,
                    "title":"Original post title",
                    "url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ"
                });
                post[media_key] = json!({"type":"youtube.com","oembed":embed});
                let data = normalize_post(post).unwrap();
                let metadata = data.media.as_ref().unwrap().oembed.as_ref().unwrap();
                assert_eq!(
                    metadata.title.as_deref(),
                    embed.get("title").and_then(Value::as_str)
                );
                assert_eq!(metadata.height, embed.get("height").and_then(Value::as_i64));
                assert_eq!(
                    metadata.provider_url.as_deref(),
                    embed.get("provider_url").and_then(Value::as_str)
                );
                assert_eq!(data.title, "Original post title");
                let response = RedditSubmittedResponse {
                    data: Data {
                        children: vec![RedditSubmittedChild {
                            data,
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let posts = crate::reddit_parser::RedditPostParser::default().parse(&response);
                assert_eq!(posts.len(), 1);
                assert_eq!(posts[0].title, "Original post title");
                assert_eq!(posts[0].url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
            }
        }
    }

    #[test]
    fn missing_or_null_preview_enabled_preserves_downloadable_media() {
        let fixture = include_str!("../../tests/mocks/reddit/submitted_response/reddit_image.json");
        let raw: Value = serde_json::from_str(fixture).unwrap();
        let original: Vec<RedditSubmittedResponse> = serde_json::from_str(fixture).unwrap();
        let parser = crate::reddit_parser::RedditPostParser::default();
        let expected = parser.parse(&original[0]);
        assert!(!expected.is_empty());
        for enabled in [
            None,
            Some(Value::Null),
            Some(json!(true)),
            Some(json!(false)),
        ] {
            let mut record = raw[0]["data"]["children"][0]["data"].clone();
            let preview = record["preview"].as_object_mut().unwrap();
            match &enabled {
                Some(value) => {
                    preview.insert("enabled".into(), value.clone());
                }
                None => {
                    preview.remove("enabled");
                }
            }
            let data = normalize_post(record).unwrap();
            assert_eq!(
                data.preview.as_ref().unwrap().enabled,
                enabled.as_ref().and_then(Value::as_bool)
            );
            let response = RedditSubmittedResponse {
                data: Data {
                    children: vec![RedditSubmittedChild {
                        data,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            let posts = parser.parse(&response);
            assert_eq!(posts.len(), expected.len());
            for (post, original) in posts.iter().zip(&expected) {
                assert_eq!(post.id, original.id);
                assert_eq!(post.url, original.url);
                assert_eq!(post.provider, original.provider);
            }
        }
    }

    #[test]
    fn incomplete_video_previews_keep_the_post_and_actual_media_url() {
        for preview in [
            json!({}),
            json!({"fallback_url":null,"height":null,"width":null,"duration":null,"hls_url":null,"is_gif":null}),
            json!({"height":480,"width":640}),
        ] {
            let data = normalize_post(json!({
                "id":"example", "created_utc":1700000000,
                "url":"https://i.redd.it/example.jpg",
                "preview":{"enabled":false,"images":[],"reddit_video_preview":preview}
            }))
            .unwrap();
            let video = data
                .preview
                .as_ref()
                .unwrap()
                .reddit_video_preview
                .as_ref()
                .unwrap();
            assert_eq!(video.fallback_url, None);
            assert_eq!(video.hls_url, None);
            assert_eq!(data.url, "https://i.redd.it/example.jpg");
        }
    }

    #[test]
    fn preserves_gallery_and_video_metadata() {
        for fixture in [
            include_str!("../../tests/mocks/reddit/submitted_response/reddit_gallery.json"),
            include_str!("../../tests/mocks/reddit/submitted_response/reddit_video.json"),
        ] {
            let original: Vec<RedditSubmittedResponse> = serde_json::from_str(fixture).unwrap();
            let raw: Value = serde_json::from_str(fixture).unwrap();
            let mut record = raw[0]["data"]["children"][0]["data"].clone();
            record.as_object_mut().unwrap().remove("ups");
            record
                .as_object_mut()
                .unwrap()
                .remove("is_reddit_media_domain");
            let normalized = normalize_post(record).unwrap();
            assert_eq!(
                normalized.gallery_data,
                original[0].data.children[0].data.gallery_data
            );
            assert_eq!(
                normalized.media_metadata,
                original[0].data.children[0].data.media_metadata
            );
            assert_eq!(normalized.media, original[0].data.children[0].data.media);
            let response = RedditSubmittedResponse {
                data: Data {
                    children: vec![RedditSubmittedChild {
                        data: normalized,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            let parser = crate::reddit_parser::RedditPostParser::default();
            let posts = parser.parse(&response);
            let expected = parser.parse(&original[0]);
            assert!(!posts.is_empty());
            assert_eq!(posts.len(), expected.len());
            for (post, expected) in posts.iter().zip(expected) {
                assert_eq!(post.id, expected.id);
                assert_eq!(post.url, expected.url);
                assert_eq!(post.media_id, expected.media_id);
            }
        }
    }

    #[test]
    fn nullable_gallery_dimensions_preserve_media_urls_ids_and_order() {
        for dimensions in [
            json!({"x":null,"y":null}),
            json!({}),
            json!({"x":640,"y":480}),
        ] {
            let mut first = json!({"u":"https://i.redd.it/first.jpg"});
            let mut second = json!({"u":"https://i.redd.it/second.jpg"});
            first
                .as_object_mut()
                .unwrap()
                .extend(dimensions.as_object().unwrap().clone());
            second
                .as_object_mut()
                .unwrap()
                .extend(dimensions.as_object().unwrap().clone());
            let data = normalize_post(json!({
                "id":"example", "created_utc":1700000000,
                "url":"https://www.reddit.com/gallery/example", "is_gallery":true,
                "gallery_data":{"items":[{"media_id":"second","id":0},{"media_id":"first","id":1}]},
                "media_metadata":{
                    "first":{"status":"valid","id":"first","s":first},
                    "second":{"status":"valid","id":"second","s":second}
                }
            }))
            .unwrap();
            let source = data.media_metadata.as_ref().unwrap()["first"]
                .s
                .as_ref()
                .unwrap();
            assert_eq!(source.x, dimensions.get("x").and_then(Value::as_i64));
            assert_eq!(source.y, dimensions.get("y").and_then(Value::as_i64));
            let response = RedditSubmittedResponse {
                data: Data {
                    children: vec![RedditSubmittedChild {
                        data,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            let posts = crate::reddit_parser::RedditPostParser::default().parse(&response);
            assert_eq!(posts.len(), 2);
            for (index, media_id) in ["second", "first"].into_iter().enumerate() {
                assert_eq!(posts[index].id, "example");
                assert_eq!(posts[index].media_id.as_deref(), Some(media_id));
                assert_eq!(posts[index].index, Some(index));
                assert_eq!(
                    posts[index].url,
                    format!("https://i.redd.it/{media_id}.jpg")
                );
            }
        }
    }

    #[test]
    fn deduplicates_before_media_expansion() {
        let child = RedditSubmittedChild {
            data: normalize_post(json!({"id":"abc", "created_utc":1})).unwrap(),
            ..Default::default()
        };
        let response = RedditSubmittedResponse {
            data: Data {
                children: vec![child],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut responses = vec![response.clone(), response];
        deduplicate(&mut responses);
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].data.children.len(), 1);
    }
}
