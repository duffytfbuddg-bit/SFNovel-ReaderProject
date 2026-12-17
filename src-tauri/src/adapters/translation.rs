//! Google Cloud Translation adapter with OS-backed credentials and a persistent chapter cache.

use crate::adapters::storage::{replace_file, NativeStorage};
use crate::domain::error::{AppError, AppResult};
use crate::domain::settings::TranslationProvider;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tauri::{AppHandle, Manager};
use tauri_plugin_keyring_store::KeyringExt;

const KEY_ACCOUNT: &str = "google-cloud-translation-api-key";
const SOURCE_LANGUAGE: &str = "zh-CN";
const TARGET_LANGUAGE: &str = "en";
const MAX_QUERY_CHARS: usize = 4_000;
const MAX_BATCH_CHARS: usize = 4_500;
const MAX_BATCH_ITEMS: usize = 20;
const MAX_CHAPTER_CHARS: usize = 150_000;
const MAX_CONCURRENT_REQUESTS: usize = 10;

#[derive(Debug, Serialize, Deserialize)]
struct TranslationCacheEntry {
    provider: String,
    source_language: String,
    target_language: String,
    translated_segments: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct GoogleTranslationResponse {
    data: GoogleTranslationData,
}

#[derive(Debug, Deserialize)]
struct GoogleTranslationData {
    translations: Vec<GoogleTranslationItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleTranslationItem {
    translated_text: String,
}

#[derive(Debug)]
struct TranslationChunk {
    segment_index: usize,
    text: String,
}

/// Save or replace the API key in the operating system credential store.
/// Passing an empty key removes the stored credential.
pub(crate) fn save_google_api_key(app: &AppHandle, api_key: &str) -> AppResult<bool> {
    let api_key = api_key.trim();
    if api_key.is_empty() {
        app.keyring()
            .store
            .delete(KEY_ACCOUNT)
            .map_err(|error| AppError::storage(format!("无法删除 Google 翻译密钥：{error}")))?;
        return Ok(false);
    }
    if api_key.len() > 512 || api_key.chars().any(char::is_whitespace) {
        return Err(AppError::invalid_input("Google Cloud API 密钥格式无效"));
    }
    app.keyring()
        .store
        .set_password(KEY_ACCOUNT, api_key)
        .map_err(|error| AppError::storage(format!("无法安全保存 Google 翻译密钥：{error}")))?;
    Ok(true)
}

/// Return whether a Google Translation credential is present without exposing it.
pub(crate) fn has_google_api_key(app: &AppHandle) -> AppResult<bool> {
    app.keyring()
        .store
        .exists_nonempty(KEY_ACCOUNT)
        .map_err(|error| AppError::storage(format!("无法读取安全凭据存储：{error}")))
}

/// Translate an ordered collection of reader text runs using the selected provider.
/// The cache is provider-specific and covers the complete ordered chapter payload.
pub(crate) async fn translate_segments(
    app: &AppHandle,
    segments: Vec<String>,
) -> AppResult<Vec<String>> {
    if segments.is_empty() {
        return Ok(segments);
    }
    let total_chars: usize = segments.iter().map(|text| text.chars().count()).sum();
    if total_chars > MAX_CHAPTER_CHARS || segments.len() > 2_000 {
        return Err(AppError::invalid_input("章节内容过长，无法一次翻译"));
    }

    let provider = NativeStorage::new(app.clone()).settings()?.translation.provider;
    let provider_id = provider.cache_id();
    let serialized = serde_json::to_vec(&(provider_id, SOURCE_LANGUAGE, TARGET_LANGUAGE, &segments))
        .map_err(|error| AppError::storage(format!("无法生成翻译缓存键：{error}")))?;
    let digest = Md5::digest(&serialized)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let cache_path = cache_path(app, provider_id, &digest)?;
    if let Ok(bytes) = fs::read(&cache_path) {
        if let Ok(cached) = serde_json::from_slice::<TranslationCacheEntry>(&bytes) {
            if cached.provider == provider_id
                && cached.source_language == SOURCE_LANGUAGE
                && cached.target_language == TARGET_LANGUAGE
                && cache_usable(&segments, &cached.translated_segments)
            {
                return Ok(cached.translated_segments);
            }
        }
    }

    let cloud_api_key = if provider == TranslationProvider::GoogleCloud {
        Some(
            app.keyring()
                .store
                .get_password(KEY_ACCOUNT)
                .map_err(|error| AppError::storage(format!("无法读取 Google 翻译密钥：{error}")))?
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| AppError::invalid_input(
                    "当前选择的是 Google Cloud Translation，请先在设置中保存 API 密钥",
                ))?,
        )
    } else {
        None
    };

    let mut translated = segments.clone();
    let mut chunks = Vec::new();
    for (segment_index, segment) in segments.iter().enumerate() {
        if !contains_han(segment) {
            continue;
        }
        for text in split_text(segment, MAX_QUERY_CHARS) {
            chunks.push(TranslationChunk { segment_index, text });
        }
        translated[segment_index].clear();
    }

    let mut incomplete = false;
    if !chunks.is_empty() {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(45))
            .build()
            .map_err(|error| AppError::upstream(format!("无法初始化翻译客户端：{error}")))?;

        if provider == TranslationProvider::GoogleCloud {
            let api_key = cloud_api_key.as_deref().ok_or_else(|| {
                AppError::invalid_input("缺少 Google Cloud Translation API 密钥")
            })?;
            let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS));
            let mut handles = Vec::new();
            let mut cursor = 0;
            while cursor < chunks.len() {
                let mut end = cursor;
                let mut batch_chars = 0;
                while end < chunks.len() && end - cursor < MAX_BATCH_ITEMS {
                    let next_chars = chunks[end].text.chars().count();
                    if end > cursor && batch_chars + next_chars > MAX_BATCH_CHARS {
                        break;
                    }
                    batch_chars += next_chars;
                    end += 1;
                }
                let queries: Vec<String> =
                    chunks[cursor..end].iter().map(|chunk| chunk.text.clone()).collect();
                let client = client.clone();
                let api_key = api_key.to_string();
                let semaphore = semaphore.clone();
                handles.push((
                    cursor,
                    end,
                    tauri::async_runtime::spawn(async move {
                        let _permit = semaphore.acquire().await;
                        request_google_translation(&client, &api_key, &queries).await
                    }),
                ));
                cursor = end;
            }
            for (start, end, handle) in handles {
                let batch = &chunks[start..end];
                match handle.await {
                    Ok(Ok(results)) if results.len() == batch.len() => {
                        for (chunk, result) in batch.iter().zip(results) {
                            let text = unescape_google_text(&result);
                            if still_untranslated(&chunk.text, &text) {
                                incomplete = true;
                            }
                            append_translated_chunk(&mut translated, chunk, &text);
                        }
                    }
                    // Keep the source chunk instead of discarding every chunk
                    // translated so far; the payload is left uncached below so
                    // a later call can complete it.
                    _ => {
                        incomplete = true;
                        for chunk in batch {
                            append_translated_chunk(&mut translated, chunk, &chunk.text);
                        }
                    }
                }
            }
        } else {
            // At most MAX_CONCURRENT_REQUESTS requests in flight. Free
            // endpoints may throttle under concurrency; the per-chunk
            // retry below covers transient failures.
            let delay_ms = match provider {
                TranslationProvider::GoogleFree => 120,
                TranslationProvider::DeeplFree => 800,
                TranslationProvider::TencentTransmart => 250,
                TranslationProvider::GoogleCloud => 0,
            };
            let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS));
            let mut handles = Vec::with_capacity(chunks.len());
            for chunk in &chunks {
                let client = client.clone();
                let semaphore = semaphore.clone();
                let text = chunk.text.clone();
                handles.push(tauri::async_runtime::spawn(async move {
                    let _permit = semaphore.acquire().await;
                    // One retry covers transient throttling and pass-through
                    // results; a chunk that still fails keeps its source text
                    // instead of discarding the whole payload.
                    let mut attempt =
                        request_provider_translation(provider, &client, &text).await;
                    if attempt
                        .as_deref()
                        .is_ok_and(|translated| still_untranslated(&text, translated))
                    {
                        attempt = Err(AppError::upstream("翻译服务返回了原文"));
                    }
                    if attempt.is_err() {
                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms.max(250)))
                            .await;
                        attempt = request_provider_translation(provider, &client, &text).await;
                        if attempt
                            .as_deref()
                            .is_ok_and(|translated| still_untranslated(&text, translated))
                        {
                            attempt = Err(AppError::upstream("翻译服务返回了原文"));
                        }
                    }
                    attempt
                }));
            }
            for (chunk, handle) in chunks.iter().zip(handles) {
                match handle.await {
                    Ok(Ok(result)) => append_translated_chunk(&mut translated, chunk, &result),
                    _ => {
                        incomplete = true;
                        append_translated_chunk(&mut translated, chunk, &chunk.text);
                    }
                }
            }
        }
    }

    // Incomplete payloads stay uncached so the next call retries the
    // chunks that kept their source text instead of freezing them.
    if !incomplete {
        persist_cache(
            &cache_path,
            &TranslationCacheEntry {
                provider: provider_id.to_string(),
                source_language: SOURCE_LANGUAGE.to_string(),
                target_language: TARGET_LANGUAGE.to_string(),
                translated_segments: translated.clone(),
            },
        )?;
    }
    Ok(translated)
}

async fn request_provider_translation(
    provider: TranslationProvider,
    client: &reqwest::Client,
    text: &str,
) -> AppResult<String> {
    match provider {
        TranslationProvider::GoogleFree => request_google_web_translation(client, text).await,
        TranslationProvider::DeeplFree => request_deepl_free_translation(client, text).await,
        TranslationProvider::TencentTransmart => {
            request_tencent_transmart_translation(client, text).await
        }
        TranslationProvider::GoogleCloud => unreachable!("handled above"),
    }
}

fn append_translated_chunk(
    translated: &mut [String],
    chunk: &TranslationChunk,
    incoming: &str,
) {
    let target = &mut translated[chunk.segment_index];
    let needs_separator = !target.is_empty()
        && !target.chars().last().is_some_and(char::is_whitespace)
        && !incoming.chars().next().is_some_and(char::is_whitespace);
    if needs_separator {
        target.push(' ');
    }
    target.push_str(incoming);
}

#[derive(Debug, Deserialize)]
struct GoogleWebTranslationResponse {
    sentences: Option<Vec<GoogleWebTranslationSentence>>,
}

#[derive(Debug, Deserialize)]
struct GoogleWebTranslationSentence {
    trans: Option<String>,
}

/// Google's consumer-facing Translate endpoint. This is not the paid Cloud API
/// and is undocumented, so Google may throttle or change it at any time.
async fn request_google_web_translation(
    client: &reqwest::Client,
    text: &str,
) -> AppResult<String> {
    let query = [
        ("client", "it"),
        ("dt", "qca"),
        ("dt", "t"),
        ("dt", "rmt"),
        ("dt", "bd"),
        ("dt", "rms"),
        ("dt", "sos"),
        ("dt", "md"),
        ("dt", "gt"),
        ("dt", "ld"),
        ("dt", "ss"),
        ("dt", "ex"),
        ("otf", "2"),
        ("dj", "1"),
        ("hl", "en"),
        ("ie", "UTF-8"),
        ("oe", "UTF-8"),
        ("sl", "auto"),
        ("tl", "en"),
    ];
    let response = client
        .post("https://translate.google.com/translate_a/single")
        .query(&query)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header(
            reqwest::header::USER_AGENT,
            "GoogleTranslate/6.29.59279 (iPhone; iOS 15.4; en; iPhone14,2)",
        )
        .form(&[("q", text)])
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                AppError::upstream("连接 Google Translate 免费服务超时")
            } else {
                AppError::upstream("无法连接 Google Translate 免费服务")
            }
        })?;
    let status = response.status();
    if !status.is_success() {
        let message = response.text().await.unwrap_or_default();
        return Err(AppError::upstream(format!(
            "Google Translate 免费服务请求失败（HTTP {}）：{}",
            status.as_u16(),
            message.chars().take(300).collect::<String>()
        )));
    }
    let body = response
        .json::<GoogleWebTranslationResponse>()
        .await
        .map_err(|error| AppError::upstream(format!("Google Translate 响应格式无效：{error}")))?;
    let result = body
        .sentences
        .unwrap_or_default()
        .into_iter()
        .filter_map(|sentence| sentence.trans)
        .collect::<String>();
    if result.is_empty() {
        return Err(AppError::upstream("Google Translate 返回了空译文"));
    }
    Ok(result)
}

/// DeepL's free oneshot endpoint, the one the official Chrome extension
/// and iOS app use. The legacy JSON-RPC backend now answers the old
/// iOS 2.9.1 profile with an upgrade banner instead of translations.
/// Reverse-engineered, not an official API; access can be throttled or
/// changed without notice. The advertised app version is resolved from
/// the App Store at runtime so a DeepL release cannot silently stale it.
async fn request_deepl_free_translation(
    client: &reqwest::Client,
    text: &str,
) -> AppResult<String> {
    let app_version = deepl_app_version(client).await;
    let payload = serde_json::json!({
        "text": [text],
        "target_lang": "en-US",
        "source_lang": "zh",
        "usage_type": "translate",
        "app_information": {
            "os": "iOS",
            "os_version": DEEPL_IOS_OS_VERSION,
            "app_version": app_version,
            "app_build": DEEPL_IOS_APP_BUILD,
            "instance_id": deepl_instance_id(),
        }
    });
    let body = serde_json::to_string(&payload)
        .map_err(|error| AppError::storage(format!("无法序列化 DeepL 请求：{error}")))?;
    let response = client
        .post(DEEPL_ONESHOT_ENDPOINT)
        .header("Content-Type", "application/json")
        .header("Authorization", "None")
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("x-app-os-version", DEEPL_IOS_OS_VERSION)
        .header("x-app-instance-id", deepl_instance_id())
        .header("x-app-session-id", deepl_session_id())
        .header(
            reqwest::header::USER_AGENT,
            format!(
                "DeepL/{app_version} CFNetwork/{DEEPL_CFNETWORK_VERSION} Darwin/{DEEPL_DARWIN_VERSION}"
            ),
        )
        .body(body)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                AppError::upstream("连接 DeepL Free 超时")
            } else {
                AppError::upstream("无法连接 DeepL Free")
            }
        })?;
    let status = response.status();
    if status.as_u16() == 429 {
        return Err(AppError::upstream(
            "DeepL Free 暂时限制了当前网络的请求频率，请稍后重试或切换翻译服务",
        ));
    }
    if !status.is_success() {
        let message = response.text().await.unwrap_or_default();
        return Err(AppError::upstream(format!(
            "DeepL Free 请求失败（HTTP {}）：{}",
            status.as_u16(),
            message.chars().take(300).collect::<String>()
        )));
    }
    let body = response
        .json::<serde_json::Value>()
        .await
        .map_err(|error| AppError::upstream(format!("DeepL Free 响应格式无效：{error}")))?;
    body.pointer("/translations/0/text")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| AppError::upstream("DeepL Free 返回了空译文"))
}

const DEEPL_ONESHOT_ENDPOINT: &str = "https://oneshot-free.www.deepl.com/v1/translate";
const DEEPL_IOS_OS_VERSION: &str = "26.0";
const DEEPL_IOS_APP_BUILD: &str = "5443737";
const DEEPL_CFNETWORK_VERSION: &str = "3826.600.41";
const DEEPL_DARWIN_VERSION: &str = "25.0.0";
const DEEPL_PINNED_APP_VERSION: &str = "26.62";
const DEEPL_APP_VERSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

static DEEPL_INSTANCE_ID: OnceLock<String> = OnceLock::new();
static DEEPL_SESSION_ID: OnceLock<String> = OnceLock::new();
static DEEPL_APP_VERSION_CACHE: OnceLock<Mutex<Option<(String, Instant)>>> = OnceLock::new();

fn deepl_instance_id() -> &'static str {
    DEEPL_INSTANCE_ID.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

fn deepl_session_id() -> &'static str {
    DEEPL_SESSION_ID.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

/// Resolve the currently advertised DeepL iOS marketing version from the
/// App Store lookup (cached 24h); fall back to the last resolved or pinned
/// version so a lookup failure never blocks translation.
async fn deepl_app_version(client: &reqwest::Client) -> String {
    let cache = DEEPL_APP_VERSION_CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((version, fetched_at)) = &*guard {
            if fetched_at.elapsed() < DEEPL_APP_VERSION_TTL {
                return version.clone();
            }
        }
    }
    let fetched = match client
        .get("https://itunes.apple.com/lookup?id=1552407475&country=us")
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(response) => match response.json::<serde_json::Value>().await {
            Ok(value) => value
                .pointer("/results/0/version")
                .and_then(serde_json::Value::as_str)
                .filter(|version| is_plausible_deepl_version(version))
                .map(str::to_string),
            Err(_) => None,
        },
        Err(_) => None,
    };
    match fetched {
        Some(version) => {
            if let Ok(mut guard) = cache.lock() {
                *guard = Some((version.clone(), Instant::now()));
            }
            version
        }
        None => match cache.lock() {
            Ok(guard) => guard
                .as_ref()
                .map(|(version, _)| version.clone())
                .unwrap_or_else(|| DEEPL_PINNED_APP_VERSION.to_string()),
            Err(_) => DEEPL_PINNED_APP_VERSION.to_string(),
        },
    }
}

fn is_plausible_deepl_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 20
        && version
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
}

/// Tencent TranSmart's public web endpoint. It needs no user API key, but
/// this is an undocumented consumer interface and may be rate-limited or changed.
async fn request_tencent_transmart_translation(
    client: &reqwest::Client,
    text: &str,
) -> AppResult<String> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let client_key = format!(
        "browser-chrome-121.0.0-Windows_10-{}-{}",
        uuid::Uuid::new_v4(),
        now_ms
    );
    let headers = |request: reqwest::RequestBuilder| {
        request
            .header("Content-Type", "application/json")
            .header("Origin", "https://transmart.qq.com")
            .header("Referer", "https://transmart.qq.com/zh-CN/index")
            .header(
                reqwest::header::USER_AGENT,
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/121.0.0.0 Safari/537.36",
            )
            .header("Cookie", format!("TSMT_CLIENT_KEY={client_key}"))
    };

    let analysis_request = serde_json::json!({
        "header": {
            "fn": "text_analysis",
            "session": "",
            "client_key": client_key,
            "user": ""
        },
        "text": text,
        "type": "plain",
        "normalize": {"merge_broken_line": "false"}
    });
    let analysis_response = headers(client.post("https://transmart.qq.com/api/imt"))
        .json(&analysis_request)
        .send()
        .await
        .map_err(|_| AppError::upstream("无法连接腾讯 TranSmart 文本分析服务"))?;
    let status = analysis_response.status();
    if !status.is_success() {
        return Err(AppError::upstream(format!(
            "腾讯 TranSmart 文本分析失败（HTTP {}）",
            status.as_u16()
        )));
    }
    let analysis = analysis_response
        .json::<serde_json::Value>()
        .await
        .map_err(|error| AppError::upstream(format!("腾讯 TranSmart 响应格式无效：{error}")))?;
    let source_language = analysis
        .get("language")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("zh");
    let sentence_list = analysis
        .get("sentence_list")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| AppError::upstream("腾讯 TranSmart 未返回句子列表"))?;
    let text_list = sentence_list
        .iter()
        .filter_map(|sentence| {
            sentence.get("tgt_str").and_then(serde_json::Value::as_str)
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    if text_list.is_empty() {
        return Err(AppError::upstream("腾讯 TranSmart 未能分析输入文本"));
    }

    let mut source_texts = Vec::with_capacity(text_list.len() + 2);
    source_texts.push(String::new());
    source_texts.extend(text_list);
    source_texts.push(String::new());
    let translation_request = serde_json::json!({
        "header": {
            "fn": "auto_translation",
            "client_key": client_key
        },
        "type": "plain",
        "model_category": "normal",
        "source": {
            "lang": source_language,
            "text_list": source_texts
        },
        "target": {"lang": "en"}
    });
    let translation_response = headers(client.post("https://transmart.qq.com/api/imt"))
        .json(&translation_request)
        .send()
        .await
        .map_err(|_| AppError::upstream("无法连接腾讯 TranSmart 翻译服务"))?;
    let status = translation_response.status();
    if !status.is_success() {
        return Err(AppError::upstream(format!(
            "腾讯 TranSmart 翻译失败（HTTP {}）",
            status.as_u16()
        )));
    }
    let body = translation_response
        .json::<serde_json::Value>()
        .await
        .map_err(|error| AppError::upstream(format!("腾讯 TranSmart 响应格式无效：{error}")))?;
    let result = body
        .get("auto_translation")
        .and_then(serde_json::Value::as_array)
        .map(|parts| {
            parts.iter().filter_map(serde_json::Value::as_str).collect::<String>()
        })
        .unwrap_or_default();
    if result.is_empty() {
        return Err(AppError::upstream("腾讯 TranSmart 返回了空译文"));
    }
    Ok(result)
}

fn cache_path(app: &AppHandle, provider: &str, digest: &str) -> AppResult<PathBuf> {
    let directory = app
        .path()
        .app_data_dir()
        .map_err(|error| AppError::storage(format!("无法解析翻译缓存目录：{error}")))?
        .join("translation-cache");
    fs::create_dir_all(&directory)
        .map_err(|error| AppError::storage(format!("无法创建翻译缓存目录：{error}")))?;
    Ok(directory.join(format!("{provider}-zh-en-{digest}.json")))
}

fn persist_cache(path: &PathBuf, entry: &TranslationCacheEntry) -> AppResult<()> {
    let bytes = serde_json::to_vec(entry)
        .map_err(|error| AppError::storage(format!("无法序列化翻译缓存：{error}")))?;
    replace_file(path, &bytes, "Google 翻译缓存")
}

/// DeepL's free endpoint now answers some requests with an "older version"
/// upgrade banner instead of a translation. Treat it exactly like
/// pass-through: never shown, never cached, old cache entries rejected.
fn is_deepl_banner(text: &str) -> bool {
    text.contains("older version of DeepL")
}

/// A result is a pass-through when the provider returned the source text
/// unchanged; such results must not be cached as translations.
fn still_untranslated(source: &str, translated: &str) -> bool {
    is_deepl_banner(translated)
        || (contains_han(source) && source.trim() == translated.trim())
}

fn cache_usable(sources: &[String], cached: &[String]) -> bool {
    sources.len() == cached.len()
        && sources
            .iter()
            .zip(cached)
            .all(|(source, translated)| !still_untranslated(source, translated))
}

fn contains_han(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(
            character,
            '\u{3400}'..='\u{4DBF}'
                | '\u{4E00}'..='\u{9FFF}'
                | '\u{F900}'..='\u{FAFF}'
                | '\u{20000}'..='\u{2FA1F}'
        )
    })
}

fn split_text(value: &str, max_chars: usize) -> Vec<String> {
    let chars: Vec<char> = value.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut end = (start + max_chars).min(chars.len());
        if end < chars.len() {
            let preferred_floor = start + (max_chars * 3 / 4);
            if let Some(boundary) = (preferred_floor..end)
                .rev()
                .find(|index| is_sentence_boundary(chars[*index - 1]))
            {
                end = boundary;
            }
        }
        if end <= start {
            end = (start + max_chars).min(chars.len());
        }
        chunks.push(chars[start..end].iter().collect());
        start = end;
    }
    chunks
}

fn is_sentence_boundary(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '。' | '！' | '？' | '；' | '，' | '、' | '.' | '!' | '?' | ';' | ','
        )
}

async fn request_google_translation(
    client: &reqwest::Client,
    api_key: &str,
    queries: &[String],
) -> AppResult<Vec<String>> {
    let payload = serde_json::json!({
        "q": queries,
        "source": SOURCE_LANGUAGE,
        "target": TARGET_LANGUAGE,
        "format": "text"
    });
    for attempt in 0..2 {
        let response = client
            .post("https://translation.googleapis.com/language/translate/v2")
            .query(&[("key", api_key)])
            .json(&payload)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    AppError::upstream("连接 Google 翻译超时")
                } else {
                    AppError::upstream("无法连接 Google 翻译服务")
                }
            })?;
        let status = response.status();
        if status.is_success() {
            let body = response
                .json::<GoogleTranslationResponse>()
                .await
                .map_err(|error| AppError::upstream(format!("Google 翻译响应格式无效：{error}")))?;
            return Ok(body
                .data
                .translations
                .into_iter()
                .map(|item| item.translated_text)
                .collect());
        }
        let message = response.text().await.unwrap_or_default();
        if attempt == 0 && (status.as_u16() == 429 || status.is_server_error()) {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            continue;
        }
        return Err(AppError::upstream(format!(
            "Google 翻译请求失败（HTTP {}）：{}",
            status.as_u16(),
            message.chars().take(500).collect::<String>()
        )));
    }
    Err(AppError::upstream("Google 翻译请求重试失败"))
}

fn unescape_google_text(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::{cache_usable, contains_han, split_text, still_untranslated, unescape_google_text};

    #[test]
    fn identifies_chinese_without_rejecting_ascii() {
        assert!(contains_han("中文 test"));
        assert!(!contains_han("English only"));
    }

    #[test]
    fn chunks_on_unicode_scalar_boundaries() {
        let chunks = split_text("甲乙丙丁戊己", 3);
        assert_eq!(chunks.concat(), "甲乙丙丁戊己");
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 3));
    }

    #[test]
    fn rejects_pass_through_results() {
        assert!(still_untranslated("章节下载", "章节下载"));
        assert!(!still_untranslated("章节下载", "Chapter downloads"));
        assert!(!still_untranslated("Chapter 3", "Chapter 3"));
        assert!(!cache_usable(&["章节".to_string()], &["章节".to_string()]));
        assert!(cache_usable(
            &["章节".to_string(), "3".to_string()],
            &["Chapter".to_string(), "3".to_string()]
        ));
    }

    #[test]
    fn decodes_google_html_entities() {
        assert_eq!(unescape_google_text("Tom &amp; Jerry &lt;3"), "Tom & Jerry <3");
    }
}
