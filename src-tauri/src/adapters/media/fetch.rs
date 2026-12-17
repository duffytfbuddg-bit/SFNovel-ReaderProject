//! 受保护图片的统一抓取与格式识别。
//!
//! 在线阅读、正文插图与漫画页面都要做同一件事：带 Referer 拉取 SF 的受保护图片，
//! 避免空响应，再按文件头决定扩展名或 MIME。三处调用共享这一份实现，避免各自维护一套。
//!
//! App 接口返回的正文插图使用 `rss.sfacg.com/.../UploadPic/` 地址。该主机的
//! `UploadPic` 路径会先返回 200 与完整 Content-Length，再在响应体中段重置或停滞
//! 连接；同一对象在 `rs.sfacg.com` 可以完整下载。因此抓取时按镜像候选依次重试。

use super::protocol::validate_sfacg_asset_url;
use crate::adapters::sfacg::source::SfSource;
use crate::domain::error::{AppError, AppResult};
use std::time::Duration;

/// 请求图片时声明的可接受格式。
pub(super) const IMAGE_ACCEPT: &str = "image/avif,image/webp,image/apng,image/*,*/*;q=0.8";

/// 一次成功读取的远程图片。
pub(crate) struct RemoteImage {
    /// 图片内容。
    pub(crate) bytes: Vec<u8>,
    /// 上游声明的 MIME 类型，已转小写；缺失时为空串。
    pub(crate) content_type: String,
}

/// 生成受保护图片的候选地址，首项为首选主机。
///
/// `rss.sfacg.com` 的 `UploadPic` 响应会中断，这类地址优先切换到 `rs.sfacg.com`；
/// 其余 `rs/rss` 图片路径保留原主机，并在失败时回退到另一台镜像。
fn image_url_candidates(url: &reqwest::Url) -> Vec<reqwest::Url> {
    let host = url.host_str().unwrap_or_default();
    let is_image_path = url.path().starts_with("/web/novel/images/");
    let is_upload_pic = url.path().starts_with("/web/novel/images/UploadPic/");
    let preferred_host = if host == "rss.sfacg.com" && is_upload_pic {
        "rs.sfacg.com"
    } else {
        host
    };
    let fallback_host = if is_image_path {
        match preferred_host {
            "rss.sfacg.com" => Some("rs.sfacg.com"),
            "rs.sfacg.com" => Some("rss.sfacg.com"),
            _ => None,
        }
    } else {
        None
    };

    let mut candidates = Vec::with_capacity(2);
    for target in [Some(preferred_host), fallback_host].into_iter().flatten() {
        let mut candidate = url.clone();
        if candidate.set_host(Some(target)).is_ok()
            && !candidates.iter().any(|existing| existing == &candidate)
        {
            candidates.push(candidate);
        }
    }
    if candidates.is_empty() {
        candidates.push(url.clone());
    }
    candidates
}

/// 拉取一张需要凭据的 SF 受保护图片。
///
/// 地址先经过 SFACG 域名校验并升级为 HTTPS；若首选主机失败，会依次尝试镜像主机。
///
/// # 参数
/// - `client`：已认证的 SF 内容源。
/// - `url`：上游图片地址。
/// - `referer`：请求图片所需的 Referer。
/// - `timeout`：可选的单次请求超时；在线浏览不设限，媒体协议转发需要。
///
/// # 错误
/// 地址非法、连接失败、请求被拒绝、读取失败或内容为空时返回上游错误。
pub(crate) async fn fetch_remote_image(
    client: &SfSource,
    url: &str,
    referer: &str,
    timeout: Option<Duration>,
) -> AppResult<RemoteImage> {
    let validated = validate_sfacg_asset_url(url)?;
    let candidates = image_url_candidates(&validated);
    let mut last_error = None;
    for candidate in &candidates {
        match fetch_remote_image_once(client, candidate.as_str(), referer, timeout).await {
            Ok(image) => return Ok(image),
            Err(error) => {
                log_warn!(
                    "[sfacg] image fetch failed: host={}, path={}, error={error}",
                    candidate.host_str().unwrap_or_default(),
                    candidate.path()
                );
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| AppError::upstream("图片资源下载失败")))
}

/// 按给定地址请求一次图片；镜像重试由调用方负责。
async fn fetch_remote_image_once(
    client: &SfSource,
    url: &str,
    referer: &str,
    timeout: Option<Duration>,
) -> AppResult<RemoteImage> {
    let mut request = client.asset_request(url, referer, IMAGE_ACCEPT);
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    let response = request
        .send()
        .await
        .map_err(|error| AppError::upstream(format!("无法连接图片资源：{error}")))?;
    let response = response
        .error_for_status()
        .map_err(|error| AppError::upstream(format!("图片资源请求被拒绝：{error}")))?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = response
        .bytes()
        .await
        .map_err(|error| AppError::upstream(format!("无法读取图片数据：{error}")))?;
    if bytes.is_empty() {
        return Err(AppError::upstream("图片内容为空"));
    }
    Ok(RemoteImage {
        bytes: bytes.to_vec(),
        content_type,
    })
}

/// 根据文件签名和 MIME 类型选择图片扩展名。
///
/// # 参数
/// - `content_type`：上游响应的 MIME 类型。
/// - `bytes`：图片文件头或完整内容。
pub(crate) fn image_extension(content_type: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "gif"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "webp"
    } else if content_type.contains("image/png") {
        "png"
    } else if content_type.contains("image/gif") {
        "gif"
    } else if content_type.contains("image/webp") {
        "webp"
    } else if content_type.contains("image/avif") {
        "avif"
    } else {
        "jpg"
    }
}

/// 根据文件签名推断图片 MIME 类型。
///
/// # 参数
/// - `bytes`：图片文件头或完整内容。
pub(super) fn image_content_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if bytes.get(4..8) == Some(b"ftyp")
        && bytes
            .get(8..12)
            .is_some_and(|brand| brand == b"avif" || brand == b"avis")
    {
        "image/avif"
    } else {
        "image/jpeg"
    }
}

#[cfg(test)]
mod tests {
    use super::image_url_candidates;

    fn candidates(value: &str) -> Vec<String> {
        let url = reqwest::Url::parse(value).expect("测试地址应合法");
        image_url_candidates(&url)
            .into_iter()
            .map(|candidate| candidate.to_string())
            .collect()
    }

    #[test]
    fn upload_pic_from_app_prefers_rs_mirror() {
        assert_eq!(
            candidates("https://rss.sfacg.com/web/novel/images/UploadPic/202610/13/a.jpg"),
            vec![
                "https://rs.sfacg.com/web/novel/images/UploadPic/202610/13/a.jpg",
                "https://rss.sfacg.com/web/novel/images/UploadPic/202610/13/a.jpg",
            ]
        );
    }

    #[test]
    fn other_sfacg_images_keep_primary_then_fallback_mirror() {
        assert_eq!(
            candidates("https://rss.sfacg.com/web/novel/images/NovelCover/Big/a.jpg"),
            vec![
                "https://rss.sfacg.com/web/novel/images/NovelCover/Big/a.jpg",
                "https://rs.sfacg.com/web/novel/images/NovelCover/Big/a.jpg",
            ]
        );
    }

    #[test]
    fn non_image_hosts_are_not_swapped() {
        assert_eq!(
            candidates("https://api.sfacg.com/some/path"),
            vec!["https://api.sfacg.com/some/path"]
        );
    }
}
