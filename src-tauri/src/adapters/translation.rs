//! Google Cloud Translation adapter with OS-backed credentials and a persistent chapter cache.

use crate::adapters::storage::replace_file;
use crate::domain::error::{AppError, AppResult};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};
use tauri_plugin_keyring_store::KeyringExt;

const KEY_ACCOUNT: &str = "google-cloud-translation-api-key";
const SOURCE_LANGUAGE: &str = "zh-CN";
const TARGET_LANGUAGE: &str = "en";
const MAX_QUERY_CHARS: usize = 4_000;
const MAX_BATCH_CHARS: usize = 4_500;
const MAX_BATCH_ITEMS: usize = 20;
const MAX_CHAPTER_CHARS: usize = 150_000;

#[derive(Debug, Serialize, Deserialize)]
struct TranslationCacheEntry {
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

/// Translate an ordered collection of reader text runs.
/// The cache key covers the full ordered chapter payload, not individual paragraphs.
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

    let serialized = serde_json::to_vec(&(SOURCE_LANGUAGE, TARGET_LANGUAGE, &segments))
        .map_err(|error| AppError::storage(format!("无法生成翻译缓存键：{error}")))?;
    let digest = Md5::digest(&serialized)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let cache_path = cache_path(app, &digest)?;
    if let Ok(bytes) = fs::read(&cache_path) {
        if let Ok(cached) = serde_json::from_slice::<TranslationCacheEntry>(&bytes) {
            if cached.source_language == SOURCE_LANGUAGE
                && cached.target_language == TARGET_LANGUAGE
                && cached.translated_segments.len() == segments.len()
            {
                return Ok(cached.translated_segments);
            }
        }
    }

    let api_key = app
        .keyring()
        .store
        .get_password(KEY_ACCOUNT)
        .map_err(|error| AppError::storage(format!("无法读取 Google 翻译密钥：{error}")))?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AppError::invalid_input("请先在设置中保存 Google Cloud Translation API 密钥"))?;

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

    if !chunks.is_empty() {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(45))
            .build()
            .map_err(|error| AppError::upstream(format!("无法初始化 Google 翻译客户端：{error}")))?;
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
            let batch = &chunks[cursor..end];
            let queries: Vec<String> = batch.iter().map(|chunk| chunk.text.clone()).collect();
            let results = request_google_translation(&client, &api_key, &queries).await?;
            if results.len() != batch.len() {
                return Err(AppError::upstream("Google 翻译返回的段落数量不匹配"));
            }
            for (chunk, result) in batch.iter().zip(results) {
                let incoming = unescape_google_text(&result);
                let target = &mut translated[chunk.segment_index];
                let needs_separator = !target.is_empty()
                    && !target.chars().last().is_some_and(char::is_whitespace)
                    && !incoming.chars().next().is_some_and(char::is_whitespace);
                if needs_separator {
                    target.push(' ');
                }
                target.push_str(&incoming);
            }
            cursor = end;
        }
    }

    persist_cache(
        &cache_path,
        &TranslationCacheEntry {
            source_language: SOURCE_LANGUAGE.to_string(),
            target_language: TARGET_LANGUAGE.to_string(),
            translated_segments: translated.clone(),
        },
    )?;
    Ok(translated)
}

fn cache_path(app: &AppHandle, digest: &str) -> AppResult<PathBuf> {
    let directory = app
        .path()
        .app_data_dir()
        .map_err(|error| AppError::storage(format!("无法解析翻译缓存目录：{error}")))?
        .join("translation-cache");
    fs::create_dir_all(&directory)
        .map_err(|error| AppError::storage(format!("无法创建翻译缓存目录：{error}")))?;
    Ok(directory.join(format!("google-zh-en-{digest}.json")))
}

fn persist_cache(path: &PathBuf, entry: &TranslationCacheEntry) -> AppResult<()> {
    let bytes = serde_json::to_vec(entry)
        .map_err(|error| AppError::storage(format!("无法序列化翻译缓存：{error}")))?;
    replace_file(path, &bytes, "Google 翻译缓存")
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
    use super::{contains_han, split_text, unescape_google_text};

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
    fn decodes_google_html_entities() {
        assert_eq!(unescape_google_text("Tom &amp; Jerry &lt;3"), "Tom & Jerry <3");
    }
}
