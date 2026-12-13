import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  allowAssetRoot,
  cancelLibraryScan,
  checkLocalInstallerUpdates,
  configureLanServer,
  deleteComic,
  deleteLibraryComic,
  exportLibraryBackup,
  getAppVersion,
  getLanServerStatus,
  getReadingInsights,
  importLibraryBackup,
  isRecycleBinUnavailableError,
  listChapterPageMetas,
  listChapterPages,
  listenLibraryFsChanged,
  listenWebpSlimProgress,
  loadLibrary,
  openLocalInstaller,
  openPath,
  packLooseChaptersToCbz,
  pickCoverImageFile,
  pickDirectory,
  recordReadingTelemetry,
  renameCollection,
  reorderCollections,
  saveReadProgress,
  scanLibrary,
  scanLocalChapters,
  setComicCoverBytes,
  setComicFavorite,
  setMangaConUpdatePolicy,
  setReaderPrefs,
  slimComicsToWebpCbz,
  syncTargetedLibraryDelta,
  toAssetUrl,
  updateComicMetadata,
} from "./api";

const { invokeMock, convertFileSrcMock, listenMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  convertFileSrcMock: vi.fn((path: string) => `asset://${path}`),
  listenMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  convertFileSrc: convertFileSrcMock,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

describe("local library API wrappers", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("loadLibrary / scanLibrary", async () => {
    invokeMock.mockResolvedValue({
      scanned: 1,
      added: 1,
      updated: 0,
      missing: 0,
      databasePath: "E:\\书架\\manga-library.sqlite",
      bookshelfRoot: "E:\\书架",
      comics: [],
    });
    await loadLibrary({
      extraRoots: ["D:/Extra"],
      bookshelfRoot: "E:\\书架",
      databasePath: "E:\\书架\\manga-library.sqlite",
    });
    await scanLibrary({
      bookshelfRoot: "E:\\书架",
      databasePath: "E:\\书架\\manga-library.sqlite",
    });
    expect(invokeMock).toHaveBeenCalledWith("load_library", {
      extraRoots: ["D:/Extra"],
      bookshelfRoot: "E:\\书架",
      databasePath: "E:\\书架\\manga-library.sqlite",
    });
    expect(invokeMock).toHaveBeenCalledWith("scan_library", {
      bookshelfRoot: "E:\\书架",
      databasePath: "E:\\书架\\manga-library.sqlite",
      extraRoots: [],
    });
  });

  it("scanLocalChapters / listChapterPages / saveReadProgress", async () => {
    invokeMock.mockResolvedValue(null);
    await scanLocalChapters({
      comicId: "local:a",
      comicDirectory: "E:\\书架\\a",
      databasePath: "lib.sqlite",
    });
    await listChapterPages({ chapterPath: "E:\\书架\\a\\第01话" });
    await saveReadProgress({
      databasePath: "lib.sqlite",
      comicId: "local:a",
      chapterId: "local:a::第01话",
      page: 3,
    });
    expect(invokeMock).toHaveBeenCalledWith("scan_local_chapters", {
      comicId: "local:a",
      comicDirectory: "E:\\书架\\a",
      databasePath: "lib.sqlite",
      force: false,
    });
    expect(invokeMock).toHaveBeenCalledWith("list_chapter_pages", {
      chapterPath: "E:\\书架\\a\\第01话",
    });
    expect(invokeMock).toHaveBeenCalledWith("save_read_progress", {
      databasePath: "lib.sqlite",
      comicId: "local:a",
      chapterId: "local:a::第01话",
      page: 3,
    });
  });

  it("metadata / favorite / reader prefs", async () => {
    invokeMock.mockResolvedValue(null);
    await updateComicMetadata({
      databasePath: "lib.sqlite",
      comicId: "local:a",
      name: "标题",
      author: "作者",
      tags: ["标签"],
    });
    await setComicFavorite({
      databasePath: "lib.sqlite",
      comicId: "local:a",
      favorited: true,
    });
    await setReaderPrefs({
      databasePath: "lib.sqlite",
      comicId: "local:a",
      readingDirection: "rtl",
      fitMode: "width",
    });
    expect(invokeMock).toHaveBeenCalledWith("update_comic_metadata", {
      databasePath: "lib.sqlite",
      comicId: "local:a",
      name: "标题",
      author: "作者",
      tags: ["标签"],
      seriesStatus: undefined,
      writeComicInfo: true,
    });
    await updateComicMetadata({
      databasePath: "lib.sqlite",
      comicId: "local:a",
      name: "标题2",
      writeComicInfo: false,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("update_comic_metadata", {
      databasePath: "lib.sqlite",
      comicId: "local:a",
      name: "标题2",
      author: undefined,
      tags: undefined,
      seriesStatus: undefined,
      writeComicInfo: false,
    });
    expect(invokeMock).toHaveBeenCalledWith("set_comic_favorite", {
      databasePath: "lib.sqlite",
      comicId: "local:a",
      favorited: true,
    });
    expect(invokeMock).toHaveBeenCalledWith("set_reader_prefs", {
      databasePath: "lib.sqlite",
      comicId: "local:a",
      readingDirection: "rtl",
      fitMode: "width",
      readMode: "page",
    });
  });

  it("getAppVersion / checkLocalInstallerUpdates / openLocalInstaller", async () => {
    invokeMock
      .mockResolvedValueOnce("2.0.0")
      .mockResolvedValueOnce({
        currentVersion: "2.0.0",
        hasUpdate: false,
        latest: null,
        packages: [],
        searchedDirs: [],
      })
      .mockResolvedValueOnce(undefined);

    await expect(getAppVersion()).resolves.toBe("2.0.0");
    await checkLocalInstallerUpdates();
    await openLocalInstaller(
      "https://github.com/qingyou0420/MangaShelf/releases/download/v2.5.0/MangaShelf_2.5.0_x64-setup.exe",
    );

    expect(invokeMock).toHaveBeenCalledWith("get_app_version");
    expect(invokeMock).toHaveBeenCalledWith("check_local_installer_updates");
    expect(invokeMock).toHaveBeenCalledWith("open_local_installer", {
      path: "https://github.com/qingyou0420/MangaShelf/releases/download/v2.5.0/MangaShelf_2.5.0_x64-setup.exe",
    });
  });

  it("pickDirectory / openPath / cancel scan / allow assets", async () => {
    invokeMock.mockResolvedValue(null);
    await pickDirectory();
    await openPath("E:\\书架");
    await cancelLibraryScan();
    await allowAssetRoot("E:\\书架");
    expect(invokeMock).toHaveBeenCalledWith("pick_directory");
    expect(invokeMock).toHaveBeenCalledWith("open_path", { path: "E:\\书架" });
    expect(invokeMock).toHaveBeenCalledWith("cancel_library_scan");
    expect(invokeMock).toHaveBeenCalledWith("allow_asset_root", {
      path: "E:\\书架",
    });
  });

  it("deleteLibraryComic defaults deleteFiles to false and forwards explicit true", async () => {
    invokeMock.mockResolvedValue({
      deletedDiskFiles: false,
      removedMangaconEntries: 0,
      cancelledTasks: 0,
    });
    await deleteLibraryComic({
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      bookshelfRoot: "E:\\书架",
    });
    expect(invokeMock).toHaveBeenLastCalledWith("delete_library_comic", {
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      bookshelfRoot: "E:\\书架",
      extraRoots: [],
      mangaConDatabasePath: undefined,
      deleteFiles: false,
    });

    await deleteLibraryComic({
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      bookshelfRoot: "E:\\书架",
      extraRoots: ["F:\\扩展书架"],
      deleteFiles: true,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("delete_library_comic", {
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      bookshelfRoot: "E:\\书架",
      extraRoots: ["F:\\扩展书架"],
      mangaConDatabasePath: undefined,
      deleteFiles: true,
    });
  });

  it("listChapterPageMetas / packLooseChaptersToCbz / extended setReaderPrefs & update policy", async () => {
    invokeMock.mockResolvedValue([]);
    await listChapterPageMetas({
      chapterPath: "E:\\书架\\a\\第01话.cbz",
      bookshelfRoot: "E:\\书架",
    });
    expect(invokeMock).toHaveBeenLastCalledWith("list_chapter_page_metas", {
      chapterPath: "E:\\书架\\a\\第01话.cbz",
      bookshelfRoot: "E:\\书架",
    });

    invokeMock.mockResolvedValue({
      packedComics: 1,
      packedChapters: 4,
      skippedActiveChapters: 0,
    });
    await packLooseChaptersToCbz({
      bookshelfRoot: "E:\\书架",
      comicId: "local:a",
      databasePath: "E:\\书架\\manga-library.sqlite",
      extraRoots: ["F:\\扩展书架"],
    });
    expect(invokeMock).toHaveBeenLastCalledWith("pack_loose_chapters_to_cbz", {
      bookshelfRoot: "E:\\书架",
      comicId: "local:a",
      databasePath: "E:\\书架\\manga-library.sqlite",
      extraRoots: ["F:\\扩展书架"],
      mangaConDatabasePath: undefined,
    });

    invokeMock.mockResolvedValue(null);
    await setReaderPrefs({
      databasePath: "lib.sqlite",
      comicId: "local:a",
      readingDirection: "rtl",
      fitMode: "contain",
      readMode: "spread",
      spreadOffset: true,
      imageFilter: "warm",
      scrollWidth: 80,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("set_reader_prefs", {
      databasePath: "lib.sqlite",
      comicId: "local:a",
      readingDirection: "rtl",
      fitMode: "contain",
      readMode: "spread",
      spreadOffset: true,
      imageFilter: "warm",
      scrollWidth: 80,
    });

    // Clearing imageFilter / scrollWidth via null maps to "" and 0 per Rust IPC contract
    await setReaderPrefs({
      databasePath: "lib.sqlite",
      comicId: "local:a",
      readingDirection: "ltr",
      fitMode: "contain",
      readMode: "page",
      imageFilter: null,
      scrollWidth: null,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("set_reader_prefs", {
      databasePath: "lib.sqlite",
      comicId: "local:a",
      readingDirection: "ltr",
      fitMode: "contain",
      readMode: "page",
      imageFilter: "",
      scrollWidth: 0,
    });

    invokeMock.mockResolvedValue({
      offlineMode: false,
      skipTankobonAutoUpdate: true,
      autoPackCbz: true,
    });
    // Omitting autoPackCbz must NOT send autoPackCbz: false (preserves backend persisted value)
    await setMangaConUpdatePolicy({
      offlineMode: false,
      skipTankobonAutoUpdate: true,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("set_mangacon_update_policy", {
      mangaConDatabasePath: undefined,
      offlineMode: false,
      skipTankobonAutoUpdate: true,
    });

    await setMangaConUpdatePolicy({
      offlineMode: false,
      skipTankobonAutoUpdate: true,
      autoPackCbz: true,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("set_mangacon_update_policy", {
      mangaConDatabasePath: undefined,
      offlineMode: false,
      skipTankobonAutoUpdate: true,
      autoPackCbz: true,
    });
  });

  it("Phase 3 IPC wrappers: cover bytes, collection rename/reorder, insights, backup & FS watcher", async () => {
    invokeMock.mockResolvedValueOnce("C:\\Covers\\custom.png");
    await expect(pickCoverImageFile()).resolves.toBe("C:\\Covers\\custom.png");
    expect(invokeMock).toHaveBeenLastCalledWith("pick_cover_image_file");

    invokeMock.mockResolvedValueOnce(null);
    await setComicCoverBytes({
      bookshelfRoot: "E:\\书架",
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      imageBytes: [137, 80, 78, 71],
    });
    expect(invokeMock).toHaveBeenLastCalledWith("set_comic_cover_bytes", {
      bookshelfRoot: "E:\\书架",
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      imageBytes: [137, 80, 78, 71],
    });

    invokeMock.mockResolvedValueOnce({
      id: "col-1",
      name: "年度精选",
      sortOrder: 1,
      comicCount: 3,
      createdAt: "2026-12-03",
    });
    await renameCollection({
      databasePath: "lib.sqlite",
      collectionId: "col-1",
      name: "年度精选",
    });
    expect(invokeMock).toHaveBeenLastCalledWith("rename_collection", {
      databasePath: "lib.sqlite",
      collectionId: "col-1",
      name: "年度精选",
    });

    invokeMock.mockResolvedValueOnce([]);
    await reorderCollections({
      databasePath: "lib.sqlite",
      collectionIds: ["col-2", "col-1"],
    });
    expect(invokeMock).toHaveBeenLastCalledWith("reorder_collections", {
      databasePath: "lib.sqlite",
      collectionIds: ["col-2", "col-1"],
    });

    invokeMock.mockResolvedValueOnce({
      totalComics: 10,
      completedComics: 2,
      readingComics: 3,
      unreadComics: 5,
      favoritedComics: 4,
      totalChapters: 200,
      readChapters: 80,
      totalBookmarks: 6,
      recentHistory: [],
      topAuthors: [],
      topTags: [],
      dailyActivity: [],
    });
    await getReadingInsights({ databasePath: "lib.sqlite", limit: 40 });
    expect(invokeMock).toHaveBeenLastCalledWith("get_reading_insights", {
      databasePath: "lib.sqlite",
      limit: 40,
    });

    invokeMock.mockResolvedValueOnce({
      filePath: "D:\\backup.json",
      comicCount: 10,
      collectionCount: 2,
      bookmarkCount: 6,
    });
    await exportLibraryBackup({
      databasePath: "lib.sqlite",
      outputPath: "D:\\backup.json",
    });
    expect(invokeMock).toHaveBeenLastCalledWith("export_library_backup", {
      databasePath: "lib.sqlite",
      outputPath: "D:\\backup.json",
    });

    invokeMock.mockResolvedValueOnce({
      restoredComics: 10,
      restoredCollections: 2,
      restoredBookmarks: 6,
    });
    await importLibraryBackup({
      databasePath: "lib.sqlite",
      inputPath: "D:\\backup.json",
    });
    expect(invokeMock).toHaveBeenLastCalledWith("import_library_backup", {
      databasePath: "lib.sqlite",
      inputPath: "D:\\backup.json",
    });

    const unlistenSpy = vi.fn();
    listenMock.mockReset();
    listenMock.mockImplementationOnce(
      async (
        _event: string,
        cb: (msg: { payload: { changedPaths: string[] } }) => void,
      ) => {
        cb({ payload: { changedPaths: ["E:\\书架\\新漫"] } });
        return unlistenSpy;
      },
    );
    const received: string[][] = [];
    const unlisten = await listenLibraryFsChanged((payload) => {
      received.push(payload.changedPaths);
    });
    expect(listenMock).toHaveBeenCalledWith(
      "library-fs-changed",
      expect.any(Function),
    );
    expect(received).toEqual([["E:\\书架\\新漫"]]);
    unlisten();
    expect(unlistenSpy).toHaveBeenCalledTimes(1);
  });

  it("v4.1/v5.0 IPC wrappers: deleteComic, syncTargetedLibraryDelta, telemetry, LAN server, and WebP slim", async () => {
    invokeMock.mockResolvedValue({});

    await deleteComic("local:a", "E:\\书架", true, true, ["F:\\副书架"]);
    expect(invokeMock).toHaveBeenLastCalledWith("delete_comic", {
      bookshelfRoot: "E:\\书架",
      extraRoots: ["F:\\副书架"],
      comicId: "local:a",
      deleteFiles: true,
      forcePermanentDelete: true,
    });

    await deleteLibraryComic({
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      bookshelfRoot: "E:\\书架",
      deleteFiles: true,
      forcePermanentDelete: true,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("delete_library_comic", {
      databasePath: "E:\\书架\\manga-library.sqlite",
      comicId: "local:a",
      bookshelfRoot: "E:\\书架",
      extraRoots: [],
      mangaConDatabasePath: undefined,
      deleteFiles: true,
      forcePermanentDelete: true,
    });

    expect(
      isRecycleBinUnavailableError(new Error("RECYCLE_BIN_UNAVAILABLE: NAS volume")),
    ).toBe(true);
    expect(isRecycleBinUnavailableError(new Error("Permission denied"))).toBe(false);

    await syncTargetedLibraryDelta(
      ["E:\\书架\\新漫\\第01话"],
      "E:\\书架",
      ["F:\\副书架"],
    );
    expect(invokeMock).toHaveBeenLastCalledWith("sync_targeted_library_delta", {
      bookshelfRoot: "E:\\书架",
      extraRoots: ["F:\\副书架"],
      targetPaths: ["E:\\书架\\新漫\\第01话"],
    });

    await recordReadingTelemetry("local:a", "local:a::ch1", 4, 42, "E:\\书架");
    expect(invokeMock).toHaveBeenLastCalledWith("record_reading_telemetry", {
      bookshelfRoot: "E:\\书架",
      comicId: "local:a",
      chapterId: "local:a::ch1",
      newlyReadPages: 4,
      durationSeconds: 42,
    });

    await getLanServerStatus();
    expect(invokeMock).toHaveBeenLastCalledWith("get_lan_server_status");

    await configureLanServer(
      { enabled: true, port: 18765, pin: "2026", allowProgressSync: true },
      "E:\\书架",
      ["F:\\副书架"],
    );
    expect(invokeMock).toHaveBeenLastCalledWith("configure_lan_server", {
      bookshelfRoot: "E:\\书架",
      extraRoots: ["F:\\副书架"],
      config: { enabled: true, port: 18765, pin: "2026", allowProgressSync: true },
    });

    await slimComicsToWebpCbz(
      ["local:a"],
      "E:\\书架",
      ["F:\\副书架"],
      true,
      "E:\\书架\\custom.sqlite",
      "D:\\MangaCon\\MangaCon.dat",
    );
    expect(invokeMock).toHaveBeenLastCalledWith("slim_comics_to_webp_cbz", {
      bookshelfRoot: "E:\\书架",
      extraRoots: ["F:\\副书架"],
      comicIds: ["local:a"],
      forcePermanentDelete: true,
      databasePath: "E:\\书架\\custom.sqlite",
      mangaConDatabasePath: "D:\\MangaCon\\MangaCon.dat",
    });

    const unlistenSpy = vi.fn();
    listenMock.mockImplementationOnce(
      async (
        _event: string,
        cb: (e: {
          payload: {
            current: number;
            total: number;
            comicTitle: string;
            chapterTitle: string;
            savedBytes: number;
          };
        }) => void,
      ) => {
        cb({
          payload: {
            current: 1,
            total: 3,
            comicTitle: "测试漫",
            chapterTitle: "第01话",
            savedBytes: 4096,
          },
        });
        return unlistenSpy;
      },
    );
    const seen: number[] = [];
    const unlisten = await listenWebpSlimProgress((p) => {
      seen.push(p.savedBytes);
    });
    expect(listenMock).toHaveBeenCalledWith(
      "library://webp-slim-progress",
      expect.any(Function),
    );
    expect(seen).toEqual([4096]);
    unlisten();
    expect(unlistenSpy).toHaveBeenCalledTimes(1);
  });

  describe("toAssetUrl", () => {
    const originalPlatform = Object.getOwnPropertyDescriptor(
      navigator,
      "platform",
    );
    const originalUa = Object.getOwnPropertyDescriptor(navigator, "userAgent");

    afterEach(() => {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
      if (originalPlatform) {
        Object.defineProperty(navigator, "platform", originalPlatform);
      }
      if (originalUa) {
        Object.defineProperty(navigator, "userAgent", originalUa);
      }
    });

    it("delegates regular local paths to convertFileSrc and maps zip:// tokens per runtime", () => {
      const zipToken = "zip://E:/书架/作品/第01话.cbz::001.jpg";
      expect(toAssetUrl("E:\\书架\\a\\001.jpg")).toBe(
        "asset://E:\\书架\\a\\001.jpg",
      );
      expect(toAssetUrl(zipToken)).toBe(`comic://${zipToken}`);

      (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
      Object.defineProperty(navigator, "platform", {
        value: "Win32",
        configurable: true,
      });
      Object.defineProperty(navigator, "userAgent", {
        value: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)",
        configurable: true,
      });
      expect(toAssetUrl(zipToken)).toBe(
        `http://comic.localhost/page?src=${encodeURIComponent(zipToken)}`,
      );

      Object.defineProperty(navigator, "platform", {
        value: "MacIntel",
        configurable: true,
      });
      Object.defineProperty(navigator, "userAgent", {
        value: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)",
        configurable: true,
      });
      expect(toAssetUrl(zipToken)).toBe(
        `comic://localhost/page?src=${encodeURIComponent(zipToken)}`,
      );
    });
  });
});
