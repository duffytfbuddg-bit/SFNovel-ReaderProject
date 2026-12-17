//! 远程目录查询与本地完成状态合并。

use crate::application::ports::{LibraryStore, RemoteGateway};
use crate::domain::catalog::{
    AudioCatalog, AudioChapterSummary, BookCommentPage, BookCommentReplyPage, BookshelfCollection,
    ChapterVolume, ComicCatalog, ComicChapterSummary, DiscoverFeed, NovelDetail, SearchNovel,
};
use crate::domain::download::MediaKind;
use crate::domain::error::{AppError, AppResult};
use crate::domain::ids::{
    validate_album_id, validate_comic_id, validate_comment_id, validate_novel_id,
    validate_positive_id, NovelId,
};
use crate::domain::library::BookScope;

/// 组合远程目录与本地完成状态的查询服务。
pub(crate) struct CatalogService<'a, R: RemoteGateway, S: LibraryStore> {
    /// 远程 SF 目录接口。
    remote: &'a R,
    /// 本地书库接口，用于标记已下载章节。
    store: &'a S,
}

impl<'a, R: RemoteGateway, S: LibraryStore> CatalogService<'a, R, S> {
    /// 创建目录查询服务。
    ///
    /// # 参数
    /// - `remote`：远程目录来源。
    /// - `store`：本地书库来源。
    pub(crate) fn new(remote: &'a R, store: &'a S) -> Self {
        Self { remote, store }
    }

    /// 搜索公开作品。
    ///
    /// # 参数
    /// - `query`：搜索关键词；去除空白后为空时返回空列表。
    ///
    /// # 错误
    /// 关键词超过 100 个字符或上游搜索失败时返回错误。
    pub(crate) async fn search(&self, query: &str) -> AppResult<Vec<SearchNovel>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        if query.chars().count() > 100 {
            return Err(AppError::invalid_input("搜索关键词不能超过 100 个字符"));
        }
        self.remote.search(query).await
    }

    /// 读取首页发现数据。
    pub(crate) async fn sys_tag_detail(
        &self,
        type_id: i64,
        sys_tag_id: i64,
    ) -> AppResult<crate::domain::catalog::SysTagDetail> {
        validate_positive_id(type_id, "分类编号")?;
        validate_positive_id(sys_tag_id, "标签编号")?;
        self.remote.sys_tag_detail(type_id, sys_tag_id).await
    }

    pub(crate) async fn sys_tag_list(
        &self,
        type_id: i64,
    ) -> AppResult<Vec<crate::domain::catalog::SysTagDetail>> {
        validate_positive_id(type_id, "分类编号")?;
        self.remote.sys_tag_list(type_id).await
    }

    pub(crate) async fn novels_by_tag(
        &self,
        type_id: i64,
        tags: &[crate::domain::catalog::TagSelection],
        mode: &str,
        sort: &str,
        page: i64,
    ) -> AppResult<Vec<SearchNovel>> {
        const PAGE_SIZE: i64 = 20;
        const FETCH_SIZE: i64 = 50;
        validate_positive_id(type_id, "分类编号")?;
        if tags.is_empty() || tags.len() > 6 {
            return Err(AppError::invalid_input("标签数量无效"));
        }
        if page < 0 {
            return Err(AppError::invalid_input("页码无效"));
        }
        if !matches!(mode, "any" | "all") {
            return Err(AppError::invalid_input("组合方式无效"));
        }
        if !matches!(sort, "hot" | "new" | "fav" | "finished") {
            return Err(AppError::invalid_input("排序方式无效"));
        }
        for tag in tags {
            validate_positive_id(tag.id, "标签编号")?;
            if tag.name.trim().is_empty() || tag.name.chars().count() > 100 {
                return Err(AppError::invalid_input("标签名称无效"));
            }
        }
        if tags.len() == 1 {
            let tag = &tags[0];
            return self
                .remote
                .novels_by_tag(type_id, tag.id, &tag.name, sort, page, PAGE_SIZE)
                .await;
        }
        let combine = |per_tag: &[Vec<SearchNovel>]| -> Vec<SearchNovel> {
            let key_of =
                |item: &SearchNovel| (item.novel_id, item.bookshelf_type.clone().unwrap_or_default());
            let mut merged: Vec<SearchNovel> = Vec::new();
            if mode == "all" {
                let mut counts: std::collections::HashMap<(i64, String), usize> =
                    std::collections::HashMap::new();
                let mut representative: std::collections::HashMap<(i64, String), SearchNovel> =
                    std::collections::HashMap::new();
                for list in per_tag {
                    let mut seen_in_list = std::collections::HashSet::new();
                    for item in list {
                        let k = key_of(item);
                        representative.entry(k.clone()).or_insert_with(|| item.clone());
                        if seen_in_list.insert(k.clone()) {
                            *counts.entry(k).or_insert(0) += 1;
                        }
                    }
                }
                for (k, count) in counts {
                    if count == per_tag.len() {
                        if let Some(item) = representative.remove(&k) {
                            merged.push(item);
                        }
                    }
                }
            } else {
                let mut seen = std::collections::HashSet::new();
                for list in per_tag {
                    for item in list {
                        if seen.insert(key_of(item)) {
                            merged.push(item.clone());
                        }
                    }
                }
            }
            if sort == "finished" {
                merged.retain(|item| item.is_finish.unwrap_or(false));
            }
            merged.sort_by(|a, b| {
                let ord = match sort {
                    "new" => b.last_update_time.cmp(&a.last_update_time),
                    "fav" => b.mark_count.unwrap_or(0).cmp(&a.mark_count.unwrap_or(0)),
                    _ => b.view_count.unwrap_or(0).cmp(&a.view_count.unwrap_or(0)),
                };
                ord.then_with(|| b.novel_id.cmp(&a.novel_id))
            });
            merged
        };
        // Adaptive scan: keep fetching per-tag pages until the combined
        // result can fill the requested page or every list is exhausted.
        // (Search endpoints return ~19 items/page regardless of size, so
        // exhaustion is an empty chunk, not a short one.)
        let needed = ((page + 1) * PAGE_SIZE) as usize;
        let mut per_tag: Vec<Vec<SearchNovel>> = tags.iter().map(|_| Vec::new()).collect();
        let mut exhausted = vec![false; tags.len()];
        let mut fetch_pages = vec![0i64; tags.len()];
        // 交集必须用精确成员列表（sysTags 接口），不能用模糊的搜索列表碰运气；
        // 热门/收藏/完结只决定交集集取齐后的排序键。
        let fetch_sort = if mode == "all" { "new" } else { sort };
        let max_rounds = if mode == "all" { 40 } else { 16 };
        for _round in 0..max_rounds {
            let mut futures = Vec::new();
            for (idx, tag) in tags.iter().enumerate() {
                if exhausted[idx] {
                    continue;
                }
                let fetch_page = fetch_pages[idx];
                futures.push(async move {
                    (
                        idx,
                        self.remote
                            .novels_by_tag(type_id, tag.id, &tag.name, fetch_sort, fetch_page, FETCH_SIZE)
                            .await,
                    )
                });
            }
            for (idx, result) in futures::future::join_all(futures).await {
                let chunk = result?;
                fetch_pages[idx] += 1;
                if chunk.is_empty() {
                    exhausted[idx] = true;
                }
                per_tag[idx].extend(chunk);
            }
            if exhausted.iter().all(|&done| done) || combine(&per_tag).len() >= needed {
                break;
            }
        }
        let merged = combine(&per_tag);
        let start = (page * PAGE_SIZE) as usize;
        if start >= merged.len() {
            return Ok(Vec::new());
        }
        Ok(merged.into_iter().skip(start).take(PAGE_SIZE as usize).collect())
    }

    pub(crate) async fn discover(&self, type_id: Option<i64>) -> AppResult<DiscoverFeed> {
        if let Some(type_id) = type_id {
            // `type_id` 是小说分类编号，不是作品编号，校验消息要说明分类。
            validate_positive_id(type_id, "分类")?;
        }
        self.remote.discover(type_id).await
    }

    /// 读取指定作品类型的公开评论。
    pub(crate) async fn book_comments(
        &self,
        kind: &str,
        novel_id: i64,
        media_id: Option<i64>,
        page: i64,
        size: i64,
        reviews: bool,
    ) -> AppResult<BookCommentPage> {
        validate_novel_id(novel_id)?;
        if !(0..=100).contains(&page) {
            return Err(AppError::invalid_input("评论页码无效"));
        }
        if !(1..=50).contains(&size) {
            return Err(AppError::invalid_input("评论数量无效"));
        }
        match kind {
            "novel" | "comic" => {}
            "audio" => {
                validate_album_id(
                    media_id.ok_or_else(|| AppError::invalid_input("有声作品缺少专辑编号"))?,
                )?;
            }
            _ => return Err(AppError::invalid_input("不支持的评论类型")),
        }
        self.remote
            .book_comments(kind, novel_id, media_id, page, size, reviews)
            .await
    }

    /// 读取评论回复。
    pub(crate) async fn comment_replies(
        &self,
        kind: &str,
        comment_id: i64,
        reviews: bool,
        page: i64,
        size: i64,
    ) -> AppResult<BookCommentReplyPage> {
        validate_comment_id(comment_id)?;
        if !(0..=100).contains(&page) {
            return Err(AppError::invalid_input("回复页码无效"));
        }
        if !(1..=50).contains(&size) {
            return Err(AppError::invalid_input("回复数量无效"));
        }
        if !matches!(kind, "novel" | "comic" | "audio") {
            return Err(AppError::invalid_input("不支持的评论类型"));
        }
        self.remote
            .comment_replies(kind, comment_id, reviews, page, size)
            .await
    }

    /// 读取小说详情。
    ///
    /// # 参数
    /// - `novel_id`：正整数小说编号。
    ///
    /// # 错误
    /// 编号非法或上游请求失败时返回错误。
    pub(crate) async fn novel_detail(&self, novel_id: NovelId) -> AppResult<NovelDetail> {
        self.remote.novel_detail(novel_id).await
    }

    /// 读取有声专辑对应的作品详情。
    ///
    /// # 参数
    /// - `album_id`：有声专辑编号。
    /// - `novel_id`：所属小说编号。
    ///
    /// # 错误
    /// 任一编号非法或上游请求失败时返回错误。
    pub(crate) async fn audio_detail(
        &self,
        album_id: i64,
        novel_id: NovelId,
    ) -> AppResult<NovelDetail> {
        validate_album_id(album_id)?;
        self.remote.audio_detail(album_id, novel_id).await
    }

    /// 读取漫画作品详情。
    ///
    /// # 参数
    /// - `comic_id`：正整数漫画编号。
    ///
    /// # 错误
    /// 编号非法或上游请求失败时返回错误。
    pub(crate) async fn comic_detail(&self, comic_id: i64) -> AppResult<NovelDetail> {
        validate_comic_id(comic_id)?;
        self.remote.comic_detail(comic_id).await
    }

    /// 读取文字分卷目录并标记本地已有章节。
    ///
    /// # 参数
    /// - `novel_id`：正整数小说编号。
    ///
    /// # 错误
    /// 编号非法、上游无章节或本地书库读取失败时返回错误。
    pub(crate) async fn chapter_volumes(&self, novel_id: NovelId) -> AppResult<Vec<ChapterVolume>> {
        let mut volumes = self.remote.text_volumes(novel_id).await?;
        if volumes.is_empty() {
            return Err(AppError::not_found("该作品没有可用的小说章节"));
        }
        let downloaded = self.store.downloaded_ids(
            MediaKind::Text,
            BookScope {
                title: None,
                novel_id: Some(novel_id.get()),
            },
        )?;
        for volume in &mut volumes {
            for chapter in &mut volume.chapters {
                chapter.downloaded = downloaded.contains(&chapter.chap_id);
            }
        }
        Ok(volumes)
    }

    /// 读取有声目录；未提供专辑编号时先按标题解析。
    ///
    /// # 参数
    /// - `novel_id`：小说编号。
    /// - `album_id`：可选的有声专辑编号。
    /// - `title_hint`：用于消歧或查找专辑的标题提示。
    ///
    /// # 错误
    /// 编号非法、专辑无法确定、上游请求失败或本地书库读取失败时返回错误。
    pub(crate) async fn audio_catalog(
        &self,
        novel_id: NovelId,
        album_id: Option<i64>,
        title_hint: Option<String>,
    ) -> AppResult<AudioCatalog> {
        let album_id = match album_id {
            Some(album_id) => {
                validate_album_id(album_id)?;
                album_id
            }
            None => {
                self.remote
                    .audio_album_id(novel_id, title_hint.as_deref())
                    .await?
            }
        };
        let (title, chapters) = self
            .remote
            .audio_catalog(album_id, title_hint.as_deref())
            .await?;
        let downloaded = self.store.downloaded_ids(
            MediaKind::Audio,
            BookScope {
                title: Some(&title),
                novel_id: Some(novel_id.get()),
            },
        )?;
        Ok(AudioCatalog {
            title,
            chapters: chapters
                .into_iter()
                .map(|chapter| AudioChapterSummary {
                    downloaded: downloaded.contains(&chapter.id),
                    id: chapter.id,
                    title: chapter.title,
                    volume: chapter.volume,
                    is_vip: chapter.is_vip,
                    is_unlocked: chapter.is_unlocked,
                })
                .collect(),
        })
    }

    /// 读取漫画目录并标记本地已有章节。
    ///
    /// # 参数
    /// - `comic_id`：漫画编号。
    /// - `source_path`：可选的来源路径，用于读取作品标题。
    /// - `title_hint`：用于生成标题回退值的提示。
    ///
    /// # 错误
    /// 编号非法、上游请求失败或本地书库读取失败时返回错误。
    pub(crate) async fn comic_catalog(
        &self,
        comic_id: i64,
        source_path: Option<String>,
        title_hint: Option<String>,
    ) -> AppResult<ComicCatalog> {
        validate_comic_id(comic_id)?;
        let (title, _) = self
            .remote
            .comic_source(comic_id, source_path.as_deref(), title_hint.as_deref())
            .await?;
        let chapters = self.remote.comic_catalog(comic_id).await?;
        let downloaded = self.store.downloaded_ids(
            MediaKind::Comic,
            BookScope {
                title: Some(&title),
                novel_id: Some(comic_id),
            },
        )?;
        Ok(ComicCatalog {
            title,
            chapters: chapters
                .into_iter()
                .map(|chapter| ComicChapterSummary {
                    id: chapter.id,
                    title: chapter.title,
                    is_vip: chapter.is_vip,
                    is_unlocked: chapter.is_unlocked,
                    downloaded: downloaded.contains(&chapter.id),
                    cover: chapter.cover,
                })
                .collect(),
        })
    }

    /// 读取当前账号的公开书架并去重。
    ///
    /// # 参数
    /// - `force_refresh`：为 true 时跳过缓存重新请求书架。
    ///
    /// # 错误
    /// 未登录或上游书架请求失败时返回错误。
    pub(crate) async fn bookshelf(
        &self,
        force_refresh: Option<bool>,
    ) -> AppResult<BookshelfCollection> {
        let public_shelf = self
            .remote
            .bookshelf(force_refresh.unwrap_or(false))
            .await?;
        let categories = public_shelf.categories;
        let mut items = Vec::new();
        for (category, record) in public_shelf.items {
            if items.iter().any(|item: &SearchNovel| {
                item.novel_id == record.id
                    && item.media_id == record.media_id
                    && item.bookshelf_type.as_deref() == Some(record.kind)
            }) {
                continue;
            }
            items.push(SearchNovel {
                novel_id: record.id,
                media_id: record.media_id,
                novel_name: record.title,
                author_name: record.author,
                novel_cover: record.cover,
                last_update_time: String::new(),
                bookshelf_name: Some(category),
                bookshelf_type: Some(record.kind.to_string()),
                source_path: record.source_path,
                ..SearchNovel::default()
            });
        }
        items.sort_by_key(|item| match item.bookshelf_type.as_deref() {
            Some("novel") => 0,
            Some("audio") => 1,
            Some("comic") => 2,
            _ => 3,
        });
        Ok(BookshelfCollection { categories, items })
    }

    /// 收藏小说、有声专辑或漫画。
    ///
    /// # 参数
    /// - `kind`：`novel`、`audio` 或 `comic`。
    /// - `novel_id`：小说编号；漫画使用漫画编号。
    /// - `media_id`：有声专辑编号。
    ///
    /// # 错误
    /// 类型不支持、编号非法或上游请求失败时返回错误。
    pub(crate) async fn add_favorite(
        &self,
        kind: &str,
        novel_id: i64,
        media_id: Option<i64>,
    ) -> AppResult<()> {
        validate_novel_id(novel_id)?;
        match kind {
            "novel" | "comic" => {}
            "audio" => {
                validate_album_id(
                    media_id.ok_or_else(|| AppError::invalid_input("有声作品缺少专辑编号"))?,
                )?;
            }
            _ => return Err(AppError::invalid_input("不支持的收藏类型")),
        }
        self.remote.add_favorite(kind, novel_id, media_id).await
    }

    /// 取消小说、有声专辑或漫画收藏。
    ///
    /// # 参数
    /// - `kind`：`novel`、`audio` 或 `comic`。
    /// - `novel_id`：小说编号；漫画使用漫画编号。
    /// - `media_id`：有声专辑编号。
    ///
    /// # 错误
    /// 类型不支持、编号非法或上游请求失败时返回错误。
    pub(crate) async fn remove_favorite(
        &self,
        kind: &str,
        novel_id: i64,
        media_id: Option<i64>,
    ) -> AppResult<()> {
        validate_novel_id(novel_id)?;
        match kind {
            "novel" | "comic" => {}
            "audio" => {
                validate_album_id(
                    media_id.ok_or_else(|| AppError::invalid_input("有声作品缺少专辑编号"))?,
                )?;
            }
            _ => return Err(AppError::invalid_input("不支持的收藏类型")),
        }
        self.remote.remove_favorite(kind, novel_id, media_id).await
    }
}
