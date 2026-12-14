import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import { onMounted, ref } from "vue";
import type {
  Book,
  ExportFormat,
  LocalBookDetail,
  LocalChapterContent,
  LocalComicChapter,
} from "../../types";
import { localAssetSource, nativeErrorMessage } from "../../utils/native";
import type { Notify } from "../../composables/useToast";

type LibraryDeskOptions = {
  notify: Notify;
};

export function createLibraryDesk({ notify }: LibraryDeskOptions) {
  const books = ref<Book[]>([]);
  const libraryManaging = ref(false);
  const confirmBook = ref<Book>();
  const localBook = ref<LocalBookDetail>();
  const localChapter = ref<LocalChapterContent>();
  const localComicChapter = ref<LocalComicChapter>();
  const localAudioTrackIndex = ref(0);
  const exportingFormat = ref<ExportFormat>();
  const openingDownloadDirectory = ref(false);
  let libraryAssetVersion = 0;

  async function refreshLibrary() {
    try {
      const listed = await invoke<Book[]>("list_local_library");
      libraryAssetVersion += 1;
      books.value = listed.map((book) => ({
        ...book,
        cover: localAssetSource(book.cover, libraryAssetVersion),
      }));
    } catch (error) {
      // 空书库是成功返回空数组，走到这里说明目录不可读，必须让用户知道。
      notify(nativeErrorMessage(error, "Failed to read local library"), "error");
    }
  }

  async function refreshLocalBook() {
    const name = localBook.value?.name;
    if (!name) return;
    try {
      const bookDetail = await invoke<LocalBookDetail>("get_local_book", {
        name,
      });
      if (localBook.value?.name !== name) return;
      for (const media of [
        bookDetail.novel,
        bookDetail.audio,
        bookDetail.comic,
      ]) {
        if (media) media.cover = localAssetSource(media.cover);
      }
      bookDetail.epubHref = localAssetSource(bookDetail.epubHref);
      bookDetail.audioTracks = bookDetail.audioTracks.map((track) => ({
        ...track,
        href: localAssetSource(track.href) || "",
      }));
      bookDetail.comicChapters = (bookDetail.comicChapters || []).map(
        (chapter) => ({
          ...chapter,
          cover: localAssetSource(chapter.cover),
        }),
      );
      localBook.value = bookDetail;
    } catch {
      // A content checkpoint may be read while the native task is writing it.
    }
  }

  /**
   * Requests Android's all-files access only after the user enters the local
   * library. The public library directory cannot be read by the WebView asset
   * protocol without this permission.
   */
  async function ensureLibraryAssetAccess() {
    try {
      const granted = await invoke<boolean>("ensure_external_storage_access");
      if (!granted)
        notify("Allow file management in system settings, then return to the local library");
      return granted;
    } catch {
      // Browser previews do not expose the mobile command.
      return true;
    }
  }

  /**
   * 打开系统文件管理器中的本地书库目录。
   *
   * 安卓端会先确认公开下载目录的访问权限，桌面端则直接交给系统打开应用书库目录。
   */
  async function openDownloadDirectory() {
    if (openingDownloadDirectory.value) return;
    openingDownloadDirectory.value = true;
    try {
      if (!(await ensureLibraryAssetAccess())) return;
      await invoke<void>("open_download_directory");
      notify("Download folder opened");
    } catch (error) {
      notify(nativeErrorMessage(error, "Failed to open download folder"), "error");
    } finally {
      openingDownloadDirectory.value = false;
    }
  }

  function deleteBook(book: Book) {
    if (libraryManaging.value) confirmBook.value = book;
  }

  async function confirmDeleteBook() {
    const book = confirmBook.value;
    if (!book) return;
    try {
      await invoke<void>("delete_local_book", { name: book.name });
      books.value = books.value.filter((item) => item.name !== book.name);
      notify(`Deleted local content: ${book.name}`);
    } catch (error) {
      notify(nativeErrorMessage(error, "Failed to delete local content"), "error");
    }
    confirmBook.value = undefined;
  }

  async function loadLocalBook(name: string) {
    try {
      const bookDetail = await invoke<LocalBookDetail>("get_local_book", {
        name,
      });
      for (const media of [
        bookDetail.novel,
        bookDetail.audio,
        bookDetail.comic,
      ]) {
        if (media) media.cover = localAssetSource(media.cover);
      }
      bookDetail.epubHref = localAssetSource(bookDetail.epubHref);
      bookDetail.audioTracks = bookDetail.audioTracks.map((track) => ({
        ...track,
        href: localAssetSource(track.href) || "",
      }));
      bookDetail.comicChapters = (bookDetail.comicChapters || []).map(
        (chapter) => ({
          ...chapter,
          cover: localAssetSource(chapter.cover),
        }),
      );
      localBook.value = bookDetail;
      return bookDetail;
    } catch (error) {
      notify(nativeErrorMessage(error, "Failed to read local book details"), "error");
      return undefined;
    }
  }

  async function openLocalComicChapter(chapterId: number) {
    const book = localBook.value;
    if (!book) return;
    try {
      const chapter = await invoke<LocalComicChapter>(
        "get_local_comic_chapter",
        {
          name: book.name,
          chapterId,
        },
      );
      chapter.pages = chapter.pages.map((page) => localAssetSource(page) || "");
      localChapter.value = undefined;
      localComicChapter.value = chapter;
      return chapter;
    } catch (error) {
      notify(nativeErrorMessage(error, "Failed to read local comic chapter"), "error");
    }
  }

  async function openLocalChapter(chapterId: number) {
    const book = localBook.value;
    if (!book) return;
    try {
      const chapter = await invoke<LocalChapterContent>(
        "get_local_chapter",
        { name: book.name, chapterId },
      );
      localComicChapter.value = undefined;
      localChapter.value = chapter;
      return chapter;
    } catch (error) {
      notify(nativeErrorMessage(error, "Failed to read local chapter"), "error");
    }
  }

  /**
   * 读取指定章节内容但不改变当前阅读状态，供翻页模式预渲染相邻章节边界页。
   * @returns 章节内容；读取失败时返回 undefined。
   */
  async function peekLocalChapter(chapterId: number) {
    const book = localBook.value;
    if (!book) return undefined;
    try {
      return await invoke<LocalChapterContent>("get_local_chapter", {
        name: book.name,
        chapterId,
      });
    } catch {
      return undefined;
    }
  }

  function openLocalAudioPlayer(trackIndex = 0) {
    if (!localBook.value?.audioTracks.length) {
      notify("No playable audiobook chapters locally");
      return;
    }
    localAudioTrackIndex.value = Math.min(
      Math.max(0, trackIndex),
      localBook.value.audioTracks.length - 1,
    );
  }

  async function exportBook(format: ExportFormat) {
    const book = localBook.value;
    if (!book) return;
    exportingFormat.value = format;
    try {
      const extension = format.startsWith("epub")
        ? "epub"
        : format === "txt"
          ? "txt"
          : "zip";
      const suffix =
        format === "epub-english"
          ? "-English"
          : format === "epub-bilingual"
            ? "-Bilingual"
            : format === "markdown"
              ? "-Markdown"
              : format === "audio"
                ? "-Audio"
                : format === "comic"
                  ? "-Comic"
                  : "";
      const selectedPath = await save({
        title: "Choose export location",
        defaultPath: `${book.name}${suffix}.${extension}`,
        filters: [{ name: extension.toUpperCase(), extensions: [extension] }],
      });
      if (!selectedPath) return;
      const isDocumentUri = selectedPath.startsWith("content://");
      const outputPath =
        isDocumentUri || selectedPath.toLowerCase().endsWith(`.${extension}`)
          ? selectedPath
          : `${selectedPath}.${extension}`;
      const result = await invoke<{ href: string; fileName: string }>(
        "export_local_book",
        { name: book.name, format, outputPath },
      );
      notify(`Exported to ${result.href}`);
    } catch (error) {
      notify(nativeErrorMessage(error, "Export failed"), "error");
    } finally {
      exportingFormat.value = undefined;
    }
  }

  onMounted(() => {
    void refreshLibrary();
  });

  return {
    books,
    libraryManaging,
    confirmBook,
    localBook,
    localChapter,
    localComicChapter,
    localAudioTrackIndex,
    exportingFormat,
    openingDownloadDirectory,
    refreshLibrary,
    refreshLocalBook,
    ensureLibraryAssetAccess,
    openDownloadDirectory,
    loadLocalBook,
    deleteBook,
    confirmDeleteBook,
    openLocalChapter,
    peekLocalChapter,
    openLocalComicChapter,
    openLocalAudioPlayer,
    exportBook,
  };
}

/** 该域对外暴露的完整上下文；页面只应通过 `useLibrary` 取用。 */
export type LibraryDesk = ReturnType<typeof createLibraryDesk>;
