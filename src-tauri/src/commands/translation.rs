//! Google Cloud Translation IPC commands.

use crate::adapters::translation;
use crate::domain::error::AppResult;

#[tauri::command]
/// Store or remove the Google Cloud Translation API key in the OS credential store.
/// An empty string removes the key; the key itself is never returned to the webview.
pub(crate) fn set_google_translation_api_key(
    app: tauri::AppHandle,
    api_key: String,
) -> AppResult<bool> {
    translation::save_google_api_key(&app, &api_key)
}

#[tauri::command]
/// Check whether a Google Translation API key is configured, without exposing it.
pub(crate) fn has_google_translation_api_key(app: tauri::AppHandle) -> AppResult<bool> {
    translation::has_google_api_key(&app)
}

#[tauri::command]
/// Translate the ordered text segments for one reader chapter.
pub(crate) async fn translate_reader_segments(
    app: tauri::AppHandle,
    segments: Vec<String>,
) -> AppResult<Vec<String>> {
    translation::translate_segments(&app, segments).await
}
