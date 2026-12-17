//! EPUB 3 导出。

use super::{create_archive, deflated, finish_archive, write_entry, ExportData};
use crate::domain::error::AppResult;
use crate::domain::library::StoredChapter;
use std::collections::HashMap;
use std::fs;
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

/// EPUB 规定的容器描述文件。
const CONTAINER: &str = "<?xml version=\"1.0\"?><container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>";

/// 导航、清单与阅读顺序的累积结果。
#[derive(Default)]
struct Toc {
    manifest: String,
    spine: String,
    nav: String,
    cover: Option<String>,
}

/// 生成 EPUB 3 文件。
///
/// # 参数
/// - `target`：EPUB 目标路径。
/// - `data`：已收集的书籍内容。
///
/// # 错误
/// 文件创建、XML 生成、条目写入或 ZIP 完成失败时返回存储类错误。
pub(super) fn write(target: &Path, data: &ExportData) -> AppResult<()> {
    let mut archive = create_archive(target, "EPUB")?;
    // `mimetype` 必须是包内第一个条目且不压缩，否则阅读器会拒绝识别。
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let compressed = deflated();
    write_entry(
        &mut archive,
        "mimetype",
        stored,
        b"application/epub+zip",
        "EPUB",
    )?;
    write_entry(
        &mut archive,
        "META-INF/container.xml",
        compressed,
        CONTAINER.as_bytes(),
        "EPUB",
    )?;
    let toc = write_chapters(&mut archive, compressed, data)?;
    write_entry(
        &mut archive,
        "OEBPS/nav.xhtml",
        compressed,
        nav_document(&toc.nav).as_bytes(),
        "EPUB",
    )?;
    write_entry(
        &mut archive,
        "OEBPS/content.opf",
        compressed,
        package(data, &toc).as_bytes(),
        "EPUB",
    )?;
    finish_archive(archive, "EPUB")
}

/// 逐章写入 XHTML 页面，同时累积导航与阅读顺序。
///
/// # 参数
/// - `archive`：目标 ZIP 写入器。
/// - `options`：章节页面的压缩方式。
/// - `data`：书籍元信息与按阅读顺序排列的章节。
fn write_chapters(
    archive: &mut ZipWriter<File>,
    options: SimpleFileOptions,
    data: &ExportData,
) -> AppResult<Toc> {
    let chapters = &data.chapters;
    let language: &str = &data.language;
    let image_directory = &data.image_directory;
    let mut toc = Toc {
        manifest: String::from(
            "<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>",
        ),
        ..Toc::default()
    };
    write_front_matter(archive, options, data, &mut toc)?;
    for (index, chapter) in chapters.iter().enumerate() {
        let id = format!("chapter-{}", index + 1);
        let file_name = format!("chapter-{:04}.xhtml", index + 1);
        toc.manifest.push_str(&format!(
            "<item id=\"{id}\" href=\"{file_name}\" media-type=\"application/xhtml+xml\"/>"
        ));
        toc.spine.push_str(&format!("<itemref idref=\"{id}\"/>"));
        toc.nav.push_str(&format!(
            "<li><a href=\"{file_name}\">{}</a></li>",
            xml(&chapter.title)
        ));
        let mut chapter_images = HashMap::new();
        for line in chapter.content.lines() {
            let Some((_alt, source)) = parse_markdown_image(line) else {
                continue;
            };
            if chapter_images.contains_key(source) {
                continue;
            }
            let Some(relative_path) = safe_local_image_path(source) else {
                continue;
            };
            let source_path = image_directory.join(&relative_path);
            if !source_path.is_file() {
                continue;
            }
            let Some((extension, media_type)) = image_type(&source_path) else {
                continue;
            };
            let image_index = toc
                .manifest
                .matches("media-type=\"image/")
                .count()
                + 1;
            let image_id = format!("image-{image_index}");
            let image_href = format!("images/image-{image_index:04}.{extension}");
            let image_bytes = fs::read(&source_path).map_err(|error| {
                crate::domain::error::AppError::storage(format!(
                    "无法读取 EPUB 插图 {}：{error}",
                    source_path.display()
                ))
            })?;
            toc.manifest.push_str(&format!(
                "<item id=\"{image_id}\" href=\"{image_href}\" media-type=\"{media_type}\"/>"
            ));
            write_entry(
                archive,
                &format!("OEBPS/{image_href}"),
                options,
                &image_bytes,
                "EPUB 插图",
            )?;
            chapter_images.insert(source.to_string(), image_href);
        }
        write_entry(
            archive,
            &format!("OEBPS/{file_name}"),
            options,
            chapter_page(chapter, language, &chapter_images).as_bytes(),
            "EPUB",
        )?;
    }
    Ok(toc)
}

/// 写入前页：封面（有本地文件时）、标题、作者、简介与原文链接，并登记到清单、书脊与导航。
fn write_front_matter(
    archive: &mut ZipWriter<File>,
    options: SimpleFileOptions,
    data: &ExportData,
    toc: &mut Toc,
) -> AppResult<()> {
    let cover = load_cover(&data.image_directory.join("novel-cover.jpeg"));
    let cover_href = cover
        .as_ref()
        .map(|(_, extension, _)| format!("images/cover.{extension}"));
    if let Some((bytes, extension, media_type)) = &cover {
        toc.manifest.push_str(&format!(
            "<item id=\"cover\" href=\"images/cover.{extension}\" media-type=\"{media_type}\" properties=\"cover-image\"/>"
        ));
        write_entry(
            archive,
            &format!("OEBPS/images/cover.{extension}"),
            options,
            bytes,
            "EPUB 封面",
        )?;
        toc.cover = Some("cover".to_string());
    }
    toc.manifest.push_str(
        "<item id=\"frontmatter\" href=\"frontmatter.xhtml\" media-type=\"application/xhtml+xml\"/>",
    );
    toc.spine.push_str("<itemref idref=\"frontmatter\"/>");
    toc.nav.push_str(&format!(
        "<li><a href=\"frontmatter.xhtml\">{}</a></li>",
        xml(&data.title)
    ));
    write_entry(
        archive,
        "OEBPS/frontmatter.xhtml",
        options,
        front_page(data, cover_href.as_deref()).as_bytes(),
        "EPUB",
    )?;
    Ok(())
}

/// 读取本地封面并按文件头识别真实格式（落盘文件名固定为 jpeg，后缀不可全信）。
fn load_cover(path: &Path) -> Option<(Vec<u8>, &'static str, &'static str)> {
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() > 20 * 1024 * 1024 {
        return None;
    }
    let (extension, media_type) = if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("jpg", "image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        ("png", "image/png")
    } else if bytes.starts_with(b"GIF8") {
        ("gif", "image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        ("webp", "image/webp")
    } else {
        image_type(path)?
    };
    Some((bytes, extension, media_type))
}

/// 生成前页 XHTML：封面、标题、作者、简介和原文链接。
fn front_page(data: &ExportData, cover_href: Option<&str>) -> String {
    let mut body = String::new();
    if let Some(href) = cover_href {
        body.push_str(&format!(
            "<p><img src=\"{}\" alt=\"{}\"/></p>",
            xml(href),
            xml(&data.title)
        ));
    }
    body.push_str(&format!("<h1>{}</h1>", xml(&data.title)));
    if !data.author.trim().is_empty() {
        body.push_str(&format!("<p>{}</p>", xml(&data.author)));
    }
    for line in data.description.lines() {
        if !line.trim().is_empty() {
            body.push_str(&format!("<p>{}</p>", xml(line)));
        }
    }
    if let Some(novel_id) = data.novel_id {
        let url = format!("https://book.sfacg.com/Novel/{novel_id}/");
        body.push_str(&format!(
            "<p><a href=\"{}\">{}</a></p>",
            xml(&url),
            xml(&url)
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"{language}\"><head><meta charset=\"utf-8\"/><title>{title}</title></head><body>{body}</body></html>",
        title = xml(&data.title),
        language = xml(&data.language),
        body = body,
    )
}

/// 生成单章的 XHTML 页面。
///
/// # 参数
/// - `chapter`：待渲染的章节。
fn chapter_page(
    chapter: &StoredChapter,
    language: &str,
    images: &HashMap<String, String>,
) -> String {
    let body = chapter
        .content
        .lines()
        .filter(|line| !line.trim_start().starts_with("## "))
        .map(|line| {
            if let Some((alt, source)) = parse_markdown_image(line) {
                return images
                    .get(source)
                    .map(|href| {
                        format!(
                            "<img src=\"{}\" alt=\"{}\"/>",
                            xml(href),
                            xml(alt)
                        )
                    })
                    .unwrap_or_else(|| xml(alt));
            }
            xml(line)
        })
        .collect::<Vec<_>>()
        .join("<br/>");
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"{language}\"><head><meta charset=\"utf-8\"/><title>{title}</title></head><body><h1>{title}</h1><p>{body}</p></body></html>",
        title = xml(&chapter.title),
        language = xml(language),
    )
}

/// Recognize the reader's local image syntax: `![alt](imgs/filename)`.
fn parse_markdown_image(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix("![")?;
    let (alt, remainder) = inner.split_once("](")?;
    let source = remainder.strip_suffix(')')?;
    if source.is_empty() || source.contains('(') || source.contains(')') {
        return None;
    }
    Some((alt, source))
}

/// Resolve an image source only when it stays inside the book's `imgs` directory.
fn safe_local_image_path(source: &str) -> Option<PathBuf> {
    let normalized = source.replace('\\', "/");
    let relative = normalized.strip_prefix("imgs/")?;
    let path = Path::new(relative);
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return None;
    }
    Some(path.to_path_buf())
}

/// Return the extension and media type accepted by common EPUB readers.
fn image_type(path: &Path) -> Option<(&'static str, &'static str)> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => Some(("jpg", "image/jpeg")),
        "png" => Some(("png", "image/png")),
        "gif" => Some(("gif", "image/gif")),
        "webp" => Some(("webp", "image/webp")),
        _ => None,
    }
}

/// 生成导航文档。
///
/// # 参数
/// - `nav`：已累积的导航条目。
fn nav_document(nav: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\"><head><meta charset=\"utf-8\"/><title>目录</title></head><body><nav epub:type=\"toc\"><h1>目录</h1><ol>{nav}</ol></nav></body></html>"
    )
}

/// 生成包文档（元数据、清单与阅读顺序）。
///
/// # 参数
/// - `data`：书籍元信息。
/// - `toc`：已累积的清单与阅读顺序。
fn package(data: &ExportData, toc: &Toc) -> String {
    let cover_meta = if toc.cover.is_some() {
        "<meta name=\"cover\" content=\"cover\"/>"
    } else {
        ""
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"book-id\" xml:lang=\"{language}\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:identifier id=\"book-id\">urn:uuid:local</dc:identifier><dc:title>{}</dc:title><dc:creator>{}</dc:creator><dc:language>{}</dc:language><dc:description>{}</dc:description>{}</metadata><manifest>{}</manifest><spine>{}</spine></package>",
        xml(&data.title),
        xml(&data.author),
        xml(&data.language),
        xml(&data.description),
        cover_meta,
        toc.manifest,
        toc.spine,
        language = xml(&data.language),
    )
}

/// 转义 XML 特殊字符。
///
/// # 参数
/// - `value`：原始文本。
fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::super::testing::{archive_entry, archive_names, sample_data, TempDir};
    use super::*;

    #[test]
    fn epub_export_writes_required_structure() {
        let dir = TempDir::new("epub");
        let data = sample_data(dir.join("audio"));
        let target = dir.join("book.epub");

        write(&target, &data).expect("导出 EPUB");

        let names = archive_names(&target);
        assert_eq!(
            names.first().map(String::as_str),
            Some("mimetype"),
            "mimetype 必须是第一个条目"
        );
        assert!(names.contains(&"META-INF/container.xml".to_string()));
        assert!(names.contains(&"OEBPS/nav.xhtml".to_string()));
        assert!(names.contains(&"OEBPS/content.opf".to_string()));
        assert_eq!(
            names
                .iter()
                .filter(|name| name.starts_with("OEBPS/chapter-"))
                .count(),
            3
        );
        assert_eq!(archive_entry(&target, "mimetype"), "application/epub+zip");
    }

    #[test]
    fn epub_package_carries_metadata_and_spine() {
        let dir = TempDir::new("epub-package");
        let data = sample_data(dir.join("audio"));
        let target = dir.join("book.epub");

        write(&target, &data).expect("导出 EPUB");

        let package = archive_entry(&target, "OEBPS/content.opf");
        assert!(
            package.contains("<dc:title>示例作品</dc:title>"),
            "应写入标题"
        );
        assert!(
            package.contains("<dc:creator>示例作者</dc:creator>"),
            "应写入作者"
        );
        assert!(
            package.contains("<dc:description>这是示例简介。</dc:description>"),
            "应写入简介"
        );
        assert_eq!(
            package.matches("<itemref").count(),
            4,
            "前页与每个章节都应有阅读顺序条目"
        );
        assert!(package.contains("href=\"nav.xhtml\""), "清单应包含导航文档");
    }

    #[test]
    fn epub_chapter_page_drops_markdown_heading() {
        let dir = TempDir::new("epub-page");
        let data = sample_data(dir.join("audio"));
        let target = dir.join("book.epub");

        write(&target, &data).expect("导出 EPUB");

        let page = archive_entry(&target, "OEBPS/chapter-0001.xhtml");
        assert!(page.contains("<h1>第一章 开端</h1>"), "章节标题应写入 h1");
        assert!(!page.contains("## "), "正文内的 Markdown 标题应被过滤");
        assert!(page.contains("这是第一章的正文。"), "应包含正文");
        assert!(page.contains("<br/>"), "段落之间应换行");
    }

    #[test]
    fn epub_export_uses_requested_language_and_embeds_local_images() {
        let dir = TempDir::new("epub-translated-assets");
        let mut data = sample_data(dir.join("audio"));
        data.language = "en".to_string();
        std::fs::create_dir_all(&data.image_directory).expect("创建图片目录");
        std::fs::write(data.image_directory.join("scene.png"), b"png-bytes")
            .expect("写入示例图片");
        data.chapters[0]
            .content
            .push_str("\n![Scene](imgs/scene.png)");
        let target = dir.join("translated.epub");

        write(&target, &data).expect("导出英文 EPUB");

        let package = archive_entry(&target, "OEBPS/content.opf");
        assert!(package.contains("<dc:language>en</dc:language>"));
        assert!(package.contains("xml:lang=\"en\""));
        assert!(package.contains("href=\"images/image-0001.png\""));
        let chapter = archive_entry(&target, "OEBPS/chapter-0001.xhtml");
        assert!(chapter.contains("xml:lang=\"en\""));
        assert!(chapter.contains("<img src=\"images/image-0001.png\" alt=\"Scene\"/>"));
        assert_eq!(
            archive_entry(&target, "OEBPS/images/image-0001.png"),
            "png-bytes"
        );
    }

    #[test]
    fn epub_escapes_xml_special_characters() {
        let dir = TempDir::new("epub-escape");
        let mut data = sample_data(dir.join("audio"));
        data.title = "A&B <C>".to_string();
        data.chapters[0].title = "D&E \"F\"".to_string();
        let target = dir.join("book.epub");

        write(&target, &data).expect("导出 EPUB");

        let nav = archive_entry(&target, "OEBPS/nav.xhtml");
        assert!(
            nav.contains("D&amp;E &quot;F&quot;"),
            "导航标题应转义，实际：{nav}"
        );
        let package = archive_entry(&target, "OEBPS/content.opf");
        assert!(
            package.contains("<dc:title>A&amp;B &lt;C&gt;</dc:title>"),
            "元数据不应出现裸 & 或 <"
        );
    }
}
