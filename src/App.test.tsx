import { act, cleanup, render, renderHook, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App";
import { useLibrarySession, FS_CHANGE_DEBOUNCE_MS } from "./hooks/useLibrarySession";
import {
  allowAssetRoot,
  cancelLibraryScan,
  checkLocalInstallerUpdates,
  checkMangaNetworkConnectivity,
  configureLanServer,
  deleteLibraryComic,
  getAppVersion,
  getLanServerStatus,
  getMangaConOverview,
  getMangaConUpdatePolicy,
  getMangaNetworkProxyConfig,
  getReadingInsights,
  importMangaConUrl,
  launchMangaConApp,
  listChapterPages,
  listCollections,
  listenLibraryFsChanged,
  listenMangaConWorkerEvent,
  listenScanProgress,
  listenWebpSlimProgress,
  loadLibrary,
  openLocalInstaller,
  openPath,
  packLooseChaptersToCbz,
  parseMangaConUrl,
  pathIsDirectory,
  pickCoverImageFile,
  pickDirectory,
  queueMangaConUpdates,
  recordReadingTelemetry,
  renameCollection,
  reorderCollections,
  saveReadProgress,
  scanLibrary,
  scanLibraryFull,
  scanLocalChapters,
  setComicCover,
  setComicCoverBytes,
  setComicFavorite,
  setMangaNetworkProxyConfig,
  setReaderPrefs,
  slimComicsToWebpCbz,
  syncTargetedLibrary,
  syncTargetedLibraryDelta,
  updateComicMetadata,
} from "./lib/api";
import { defaultLibraryPaths } from "./lib/defaults";
import type { LibraryComic, MangaConWorkerEvent } from "./lib/types";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string) => `asset://${path}`,
  invoke: vi.fn(),
}));

vi.mock("./lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/api")>()),
  allowAssetRoot: vi.fn(),
  cancelLibraryScan: vi.fn(),
  checkLocalInstallerUpdates: vi.fn(),
  getAppVersion: vi.fn(),
  getMangaConOverview: vi.fn(),
  getMangaConUpdatePolicy: vi.fn(),
  queueMangaConUpdates: vi.fn(),
  repairMangaConFailedTasks: vi.fn(),
  resumeMangaConUnfinishedTasks: vi.fn(),
  clearMangaConFinishedTasks: vi.fn(),
  setMangaConWebpToPng: vi.fn(),
  launchMangaConApp: vi.fn(),
  stopMangaConApp: vi.fn(),
  parseMangaConUrl: vi.fn(),
  importMangaConUrl: vi.fn(),
  syncTargetedLibrary: vi.fn(),
  syncTargetedLibraryDelta: vi.fn(),
  recordReadingTelemetry: vi.fn().mockResolvedValue(undefined),
  getLanServerStatus: vi.fn().mockResolvedValue({
    running: false,
    port: 18765,
    pinEnabled: false,
    pin: null,
    allowProgressSync: true,
    urls: [],
    opdsUrls: [],
    lastError: null,
  }),
  configureLanServer: vi.fn(),
  slimComicsToWebpCbz: vi.fn(),
  listenWebpSlimProgress: vi.fn().mockResolvedValue(() => undefined),
  scanLibraryFull: vi.fn(),
  listChapterPages: vi.fn(),
  listenScanProgress: vi.fn().mockResolvedValue(() => undefined),
  listenExtractProgress: vi.fn().mockResolvedValue(() => undefined),
  listenLibraryFsChanged: vi.fn().mockResolvedValue(() => undefined),
  listenMangaConWorkerEvent: vi.fn().mockResolvedValue(() => undefined),
  loadLibrary: vi.fn(),
  deleteLibraryComic: vi.fn(),
  listCoverCandidates: vi.fn(),
  listCollections: vi.fn().mockResolvedValue([]),
  setComicCover: vi.fn(),
  pickCoverImageFile: vi.fn(),
  setComicCoverBytes: vi.fn(),
  renameCollection: vi.fn(),
  reorderCollections: vi.fn(),
  getReadingInsights: vi.fn(),
  exportLibraryBackup: vi.fn(),
  importLibraryBackup: vi.fn(),
  openLocalInstaller: vi.fn(),
  openPath: vi.fn(),
  packLooseChaptersToCbz: vi.fn(),
  pickDirectory: vi.fn(),
  pathIsDirectory: vi.fn().mockResolvedValue(true),
  clearReadProgress: vi.fn(),
  saveReadProgress: vi.fn(),
  scanLibrary: vi.fn(),
  scanLocalChapters: vi.fn(),
  setComicFavorite: vi.fn(),
  setReaderPrefs: vi.fn(),
  updateComicMetadata: vi.fn(),
  getMangaNetworkProxyConfig: vi.fn().mockResolvedValue({
    mode: "system",
    customUrl: "",
  }),
  setMangaNetworkProxyConfig: vi.fn(),
  checkMangaNetworkConnectivity: vi.fn(),
}));

const checkMangaNetworkConnectivityMock = vi.mocked(checkMangaNetworkConnectivity);
const getMangaNetworkProxyConfigMock = vi.mocked(getMangaNetworkProxyConfig);
const setMangaNetworkProxyConfigMock = vi.mocked(setMangaNetworkProxyConfig);

const checkLocalInstallerUpdatesMock = vi.mocked(checkLocalInstallerUpdates);
const deleteLibraryComicMock = vi.mocked(deleteLibraryComic);
const getAppVersionMock = vi.mocked(getAppVersion);
const getMangaConOverviewMock = vi.mocked(getMangaConOverview);
const getMangaConUpdatePolicyMock = vi.mocked(getMangaConUpdatePolicy);
const queueMangaConUpdatesMock = vi.mocked(queueMangaConUpdates);
const parseMangaConUrlMock = vi.mocked(parseMangaConUrl);
const importMangaConUrlMock = vi.mocked(importMangaConUrl);
const launchMangaConAppMock = vi.mocked(launchMangaConApp);
const syncTargetedLibraryMock = vi.mocked(syncTargetedLibrary);
const syncTargetedLibraryDeltaMock = vi.mocked(syncTargetedLibraryDelta);
const recordReadingTelemetryMock = vi.mocked(recordReadingTelemetry);
const getLanServerStatusMock = vi.mocked(getLanServerStatus);
const configureLanServerMock = vi.mocked(configureLanServer);
const slimComicsToWebpCbzMock = vi.mocked(slimComicsToWebpCbz);
const listenWebpSlimProgressMock = vi.mocked(listenWebpSlimProgress);
const openLocalInstallerMock = vi.mocked(openLocalInstaller);
const listChapterPagesMock = vi.mocked(listChapterPages);
const listenMangaConWorkerEventMock = vi.mocked(listenMangaConWorkerEvent);
const listenLibraryFsChangedMock = vi.mocked(listenLibraryFsChanged);
const listenScanProgressMock = vi.mocked(listenScanProgress);
const getReadingInsightsMock = vi.mocked(getReadingInsights);
const listCollectionsMock = vi.mocked(listCollections);
const pickCoverImageFileMock = vi.mocked(pickCoverImageFile);
const setComicCoverMock = vi.mocked(setComicCover);
const setComicCoverBytesMock = vi.mocked(setComicCoverBytes);
const renameCollectionMock = vi.mocked(renameCollection);
const reorderCollectionsMock = vi.mocked(reorderCollections);
const updateComicMetadataMock = vi.mocked(updateComicMetadata);
const scanLibraryFullMock = vi.mocked(scanLibraryFull);
const loadLibraryMock = vi.mocked(loadLibrary);
const saveReadProgressMock = vi.mocked(saveReadProgress);
const scanLibraryMock = vi.mocked(scanLibrary);
const scanLocalChaptersMock = vi.mocked(scanLocalChapters);
const setComicFavoriteMock = vi.mocked(setComicFavorite);
const setReaderPrefsMock = vi.mocked(setReaderPrefs);
const allowAssetRootMock = vi.mocked(allowAssetRoot);
const cancelLibraryScanMock = vi.mocked(cancelLibraryScan);
const pickDirectoryMock = vi.mocked(pickDirectory);
const openPathMock = vi.mocked(openPath);
const packLooseChaptersToCbzMock = vi.mocked(packLooseChaptersToCbz);
const pathIsDirectoryMock = vi.mocked(pathIsDirectory);

const loadedComics: LibraryComic[] = [
  {
    id: "local:a",
    name: "婚纱之中待到花火散去",
    location: "婚纱之中待到花火散去",
    tags: ["测试作者"],
    localPath: "E:\\书架\\婚纱之中待到花火散去",
    coverPath: "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
    chapterCount: 1,
    imageCount: 2,
    latestChapterTitle: "第01话",
    readProgressPage: 0,
    scanStatus: "matched",
    favorited: false,
    readingDirection: "ltr",
    fitMode: "contain",
  },
];

describe("App", () => {
  beforeEach(() => {
    checkLocalInstallerUpdatesMock.mockReset();
    deleteLibraryComicMock.mockReset();
    getAppVersionMock.mockReset();
    getMangaConOverviewMock.mockReset();
    getMangaConUpdatePolicyMock.mockReset();
    queueMangaConUpdatesMock.mockReset();
    launchMangaConAppMock.mockReset();
    syncTargetedLibraryMock.mockReset();
    syncTargetedLibraryDeltaMock.mockReset();
    recordReadingTelemetryMock.mockReset();
    recordReadingTelemetryMock.mockResolvedValue(undefined);
    getLanServerStatusMock.mockReset();
    getLanServerStatusMock.mockResolvedValue({
      running: false,
      port: 18765,
      pinEnabled: false,
      pin: null,
      allowProgressSync: true,
      urls: [],
      opdsUrls: [],
      lastError: null,
    });
    configureLanServerMock.mockReset();
    slimComicsToWebpCbzMock.mockReset();
    listenWebpSlimProgressMock.mockReset();
    listenWebpSlimProgressMock.mockResolvedValue(() => undefined);
    openLocalInstallerMock.mockReset();
    listChapterPagesMock.mockReset();
    listenMangaConWorkerEventMock.mockReset();
    listenLibraryFsChangedMock.mockReset();
    listenScanProgressMock.mockReset();
    getReadingInsightsMock.mockReset();
    listCollectionsMock.mockReset();
    listCollectionsMock.mockResolvedValue([]);
    pickCoverImageFileMock.mockReset();
    setComicCoverMock.mockReset();
    setComicCoverBytesMock.mockReset();
    renameCollectionMock.mockReset();
    reorderCollectionsMock.mockReset();
    updateComicMetadataMock.mockReset();
    scanLibraryFullMock.mockReset();
    loadLibraryMock.mockReset();
    saveReadProgressMock.mockReset();
    scanLibraryMock.mockReset();
    scanLocalChaptersMock.mockReset();
    setComicFavoriteMock.mockReset();
    setReaderPrefsMock.mockReset();
    allowAssetRootMock.mockReset();
    cancelLibraryScanMock.mockReset();
    pickDirectoryMock.mockReset();
    openPathMock.mockReset();
    packLooseChaptersToCbzMock.mockReset();
    pathIsDirectoryMock.mockReset();
    window.localStorage.clear();

    listenMangaConWorkerEventMock.mockResolvedValue(() => undefined);
    listenLibraryFsChangedMock.mockResolvedValue(() => undefined);
    listenScanProgressMock.mockResolvedValue(() => undefined);
    getReadingInsightsMock.mockResolvedValue({
      totalComics: 1,
      completedComics: 0,
      readingComics: 1,
      unreadComics: 0,
      favoritedComics: 0,
      totalChapters: 2,
      readChapters: 1,
      totalBookmarks: 0,
      recentHistory: [],
      topAuthors: [],
      topTags: [],
      dailyActivity: [],
    });
    getMangaConUpdatePolicyMock.mockResolvedValue({
      offlineMode: false,
      skipTankobonAutoUpdate: true,
    });
    allowAssetRootMock.mockResolvedValue(undefined);
    cancelLibraryScanMock.mockResolvedValue(undefined);
    pickDirectoryMock.mockResolvedValue(null);
    openPathMock.mockResolvedValue(undefined);
    pathIsDirectoryMock.mockResolvedValue(true);
    getAppVersionMock.mockResolvedValue("2.0.0");
    getMangaConOverviewMock.mockResolvedValue({
      available: true,
      executableAvailable: true,
      databasePath: "C:\\Users\\Administrator\\AppData\\Local\\MangaCon3\\MangaCon.dat",
      executablePath: "E:\\漫画控\\MangaCon.exe",
      downloadFolder: "E:\\书架",
      isProcessRunning: false,
      totalTrackedMangas: 570,
      maxUpdateTick: 1730600000,
      webpToPng: false,
      pendingUpdates: [],
      localGaps: [],
      localGapsCount: 0,
      taskStatus: {
        totalTasks: 0,
        activeTasks: 0,
        finishedTasks: 0,
        failedTasks: 0,
        totalErrors: 0,
        recentTasks: [],
        affectedLocations: [],
      },
    });
    checkLocalInstallerUpdatesMock.mockResolvedValue({
      currentVersion: "2.0.0",
      hasUpdate: false,
      latest: null,
      packages: [],
      searchedDirs: [],
    });
    openLocalInstallerMock.mockResolvedValue(undefined);
    deleteLibraryComicMock.mockResolvedValue({
      deletedDiskFiles: true,
      deletedDiskPath: "E:\\书架\\婚纱之中待到花火散去",
      removedMangaconEntries: 1,
      cancelledTasks: 0,
    });
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [],
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 0,
      added: 0,
      updated: 0,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [],
    });
    syncTargetedLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 1,
      unchanged: 0,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("启动时加载本地索引且不启动外部引擎", async () => {
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });

    render(<App />);

    await waitFor(() => {
      expect(loadLibraryMock).toHaveBeenCalledWith({
        ...defaultLibraryPaths,
        extraRoots: [],
      });
    });
    await waitFor(() => {
      expect(scanLibraryMock).toHaveBeenCalled();
    });
    expect(screen.getByRole("heading", { name: "书库" })).toBeInTheDocument();
    expect(screen.getAllByText("婚纱之中待到花火散去").length).toBeGreaterThan(0);
    expect(screen.queryByRole("button", { name: "下载" })).not.toBeInTheDocument();
    expect(screen.queryByText(/漫画控/)).not.toBeInTheDocument();
    expect(screen.queryByText(/下载引擎/)).not.toBeInTheDocument();
  });

  it("发现本地更高版本安装包时在版本号旁显示更新按钮并可启动安装", async () => {
    const user = userEvent.setup();
    checkLocalInstallerUpdatesMock.mockResolvedValue({
      currentVersion: "2.0.0",
      hasUpdate: true,
      latest: {
        path: "D:\\Grisia Studio\\Manga Library\\release\\Manga Library_2.1.0_x64-setup.exe",
        fileName: "Manga Library_2.1.0_x64-setup.exe",
        version: "2.1.0",
        isNewer: true,
      },
      packages: [],
      searchedDirs: ["D:\\Grisia Studio\\Manga Library\\release"],
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByTestId("sidebar-app-update")).toHaveTextContent(
        "更新 v2.1.0",
      );
    });

    await user.click(screen.getByTestId("sidebar-app-update"));
    await waitFor(() => {
      expect(openLocalInstallerMock).toHaveBeenCalledWith(
        "D:\\Grisia Studio\\Manga Library\\release\\Manga Library_2.1.0_x64-setup.exe",
      );
    });
  });

  it("扫描书架后可打开阅读并恢复进度", async () => {
    const user = userEvent.setup();
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 1,
      updated: 0,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
      establishedBaseline: true,
    });
    scanLocalChaptersMock.mockResolvedValue([
      {
        id: "local:a::第01话",
        comicId: "local:a",
        title: "第01话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
        ordinal: 1,
        pageCount: 2,
        readProgressPage: 0,
        specialKind: "regular",
      },
    ]);
    listChapterPagesMock.mockResolvedValue([
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
    ]);
    saveReadProgressMock.mockResolvedValue({
      ...loadedComics[0],
      readProgressPage: 1,
      lastReadChapterId: "local:a::第01话",
      lastReadAt: "2026-08-17 12:00:00",
    });

    render(<App />);

    await user.click(
      await screen.findByRole("button", { name: /导入现有书库|扫描书架/ }),
    );
    await waitFor(() => {
      expect(scanLibraryMock).toHaveBeenCalledWith({
        ...defaultLibraryPaths,
        extraRoots: [],
      });
    });
    expect(
      screen.getAllByText(/已导入现有书库 1 部，已作为基准/).length,
    ).toBeGreaterThan(0);

    await user.click(
      screen.getByRole("button", { name: "查看 婚纱之中待到花火散去" }),
    );
    expect(await screen.findByRole("button", { name: "开始阅读" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "开始阅读" }));
    expect(
      await screen.findByRole("heading", { name: "婚纱之中待到花火散去" }),
    ).toBeInTheDocument();
    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "返回书库" })).toBeInTheDocument();
  });

  it("continues from the library card and returns to the library", async () => {
    const user = userEvent.setup();
    const historyComic = {
      ...loadedComics[0],
      lastReadAt: "2026-08-17 12:00:00",
      lastReadChapterId: "local:a::第01话",
      lastReadChapterTitle: "第01话",
      readProgressPage: 1,
    };
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [historyComic],
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [historyComic],
      baselineCompleted: true,
    });
    scanLocalChaptersMock.mockResolvedValue([
      {
        id: "local:a::第01话",
        comicId: "local:a",
        title: "第01话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
        ordinal: 1,
        pageCount: 2,
        readProgressPage: 1,
        specialKind: "regular",
      },
    ]);
    listChapterPagesMock.mockResolvedValue([
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
    ]);

    render(<App />);
    await screen.findAllByText("婚纱之中待到花火散去");
    expect(screen.queryByRole("button", { name: "历史" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "继续阅读" }));
    expect(await screen.findByAltText("第01话 第 2 页")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "返回书库" }));
    expect(screen.getByRole("heading", { name: "书库" })).toBeInTheDocument();
  });

  it("打开更新中心可查看待更章节、一键入队并按需同步书架", async () => {
    const user = userEvent.setup();
    getMangaConOverviewMock.mockResolvedValue({
      available: true,
      executableAvailable: true,
      databasePath: "C:\\Users\\Administrator\\AppData\\Local\\MangaCon3\\MangaCon.dat",
      executablePath: "E:\\漫画控\\MangaCon.exe",
      downloadFolder: "E:\\书架",
      isProcessRunning: false,
      totalTrackedMangas: 570,
      maxUpdateTick: 1730600000,
      webpToPng: false,
      pendingUpdates: [
        {
          mangaId: 101,
          volumeId: 202,
          mangaName: "婚纱之中待到花火散去",
          uri: "cp:123",
          sourceLabel: "拷贝",
          volumeKey: "vol-1",
          chapterTitle: "第02话",
          location: "婚纱之中待到花火散去",
          isGap: false,
        },
      ],
      localGaps: [],
      localGapsCount: 0,
      taskStatus: {
        totalTasks: 0,
        activeTasks: 0,
        finishedTasks: 0,
        failedTasks: 0,
        totalErrors: 0,
        recentTasks: [],
        affectedLocations: ["婚纱之中待到花火散去"],
      },
    });
    queueMangaConUpdatesMock.mockResolvedValue({
      backupPath: "C:\\Users\\Administrator\\AppData\\Local\\MangaCon3\\MangaCon.dat.companion-backup-1",
      totalUpdates: 1,
      queued: 1,
      skippedExisting: 0,
      clearedUpdateMarkers: 1,
      affectedLocations: ["婚纱之中待到花火散去"],
      launched: true,
      confirm: {
        found: true,
        clicked: true,
        dialogTitle: "继续之前未完成的下载任务吗？",
      },
    });

    render(<App />);

    const updateCenterBtn = await screen.findByRole("button", {
      name: /更新中心/,
    });
    await waitFor(() => expect(updateCenterBtn).toHaveTextContent("1 待更"));

    await user.click(updateCenterBtn);
    expect(
      await screen.findByRole("heading", { name: "连载更新与增量同步中心" }),
    ).toBeInTheDocument();
    expect(screen.getByText("第02话")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: /一键入队并启动更新/ }),
    );
    await waitFor(() => {
      expect(queueMangaConUpdatesMock).toHaveBeenCalledWith(
        expect.objectContaining({
          selectedVolumeIds: [202],
          includeLocalGaps: false,
        }),
      );
    });

    await user.click(screen.getByRole("button", { name: "按需同步书架" }));
    await waitFor(() => {
      expect(syncTargetedLibraryMock).toHaveBeenCalledWith(
        expect.objectContaining({
          bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
        }),
        { targetLocations: ["婚纱之中待到花火散去"] },
      );
    });
  });

  it("支持通过网址解析新漫画、选择章节并导入后台下载", async () => {
    const user = userEvent.setup();
    parseMangaConUrlMock.mockResolvedValue({
      uri: "cp:duotianshijiangzuobudaowa",
      sourceKey: "cp",
      sourceLabel: "拷贝漫画",
      mangaKey: "duotianshijiangzuobudaowa",
      canonicalUrl: "https://www.copy4000.com/comic/duotianshijiangzuobudaowa",
      name: "堕天使酱做不到哇",
      location: "堕天使酱做不到哇",
      authors: ["作者A"],
      finished: false,
      alreadyInFavorites: false,
      totalChapters: 2,
      downloadedChapters: 0,
      sections: [
        {
          name: "单话",
          volumes: [
            {
              key: "vol-1",
              title: "第01话",
              alreadyDownloaded: false,
              alreadyQueued: false,
            },
            {
              key: "vol-2",
              title: "第02话",
              alreadyDownloaded: false,
              alreadyQueued: false,
            },
          ],
        },
      ],
    });
    importMangaConUrlMock.mockResolvedValue({
      backupPath: "C:\\Users\\Administrator\\AppData\\Local\\MangaCon3\\MangaCon.dat.bak",
      mangaId: 580,
      uri: "cp:duotianshijiangzuobudaowa",
      name: "堕天使酱做不到哇",
      location: "堕天使酱做不到哇",
      addedToFavorites: true,
      totalVolumesSaved: 2,
      queued: 2,
      skippedExisting: 0,
      launched: true,
      launchPid: 9527,
      confirm: {
        found: true,
        clicked: true,
        dialogTitle: "MangaCon.headless",
      },
      affectedLocations: ["堕天使酱做不到哇"],
    });

    render(<App />);

    const urlImportBtn = await screen.findByRole("button", {
      name: "网址导入",
    });
    await user.click(urlImportBtn);

    const urlInput = await screen.findByPlaceholderText(/粘贴漫画详情页网址/);
    await user.type(
      urlInput,
      "https://www.copy4000.com/comic/duotianshijiangzuobudaowa",
    );
    await user.click(screen.getByRole("button", { name: "解析章节" }));

    expect(await screen.findByText("堕天使酱做不到哇")).toBeInTheDocument();
    expect(screen.getByText("第01话")).toBeInTheDocument();
    expect(screen.getByText("第02话")).toBeInTheDocument();

    const importBtn = screen.getByRole("button", {
      name: /导入并开始下载（2 话）/,
    });
    await user.click(importBtn);

    await waitFor(() => {
      expect(importMangaConUrlMock).toHaveBeenCalledWith(
        expect.objectContaining({
          request: expect.objectContaining({
            uri: "cp:duotianshijiangzuobudaowa",
            name: "堕天使酱做不到哇",
            selectedVolumeKeys: ["vol-1", "vol-2"],
            addToFavorites: true,
          }),
        }),
      );
    });
  });

  it("每次启动时自动触发远端更新检测，且保持运行时每隔1小时自动检测", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      launchMangaConAppMock.mockResolvedValue({ pid: 4321 });
      render(<App />);

      await waitFor(() => {
        expect(launchMangaConAppMock).toHaveBeenCalledTimes(1);
      });

      await vi.advanceTimersByTimeAsync(60 * 60 * 1000);
      await waitFor(() => {
        expect(launchMangaConAppMock).toHaveBeenCalledTimes(2);
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("支持在更新中心本地缺话标签页勾选并一键补齐缺话，以及未匹配漫画在线重下", async () => {
    const user = userEvent.setup();
    const missingComic: LibraryComic = {
      id: "local:missing-one",
      name: "漏话测试漫画",
      location: "漏话测试漫画",
      sourceUri: "cp:louhuaceshi",
      tags: [],
      chapterCount: 5,
      imageCount: 100,
      readProgressPage: 0,
      scanStatus: "missing",
      favorited: false,
      readingDirection: "ltr",
      fitMode: "contain",
    };
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [missingComic],
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 0,
      added: 0,
      updated: 0,
      missing: 1,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [missingComic],
      baselineCompleted: true,
    });
    getMangaConOverviewMock.mockResolvedValue({
      available: true,
      executableAvailable: true,
      databasePath: "C:\\Users\\Administrator\\AppData\\Local\\MangaCon3\\MangaCon.dat",
      executablePath: "E:\\漫画控\\MangaCon.exe",
      downloadFolder: "E:\\书架",
      isProcessRunning: false,
      totalTrackedMangas: 570,
      maxUpdateTick: 1730600000,
      webpToPng: false,
      pendingUpdates: [],
      localGaps: [
        {
          mangaId: 11,
          volumeId: 501,
          mangaName: "漏话测试漫画",
          uri: "cp:louhuaceshi",
          sourceLabel: "拷贝",
          volumeKey: "vol-3",
          chapterTitle: "第03话",
          location: "漏话测试漫画",
          isGap: true,
        },
        {
          mangaId: 11,
          volumeId: 502,
          mangaName: "漏话测试漫画",
          uri: "cp:louhuaceshi",
          sourceLabel: "拷贝",
          volumeKey: "vol-4",
          chapterTitle: "第04话",
          location: "漏话测试漫画",
          isGap: true,
        },
      ],
      localGapsCount: 2,
      taskStatus: {
        totalTasks: 0,
        activeTasks: 0,
        finishedTasks: 0,
        failedTasks: 0,
        totalErrors: 0,
        recentTasks: [],
        affectedLocations: [],
      },
    });
    queueMangaConUpdatesMock.mockResolvedValue({
      backupPath: "bak",
      totalUpdates: 2,
      queued: 2,
      skippedExisting: 0,
      clearedUpdateMarkers: 0,
      affectedLocations: ["漏话测试漫画"],
      launched: true,
      confirm: { found: false, clicked: false },
    });
    parseMangaConUrlMock.mockResolvedValue({
      uri: "cp:louhuaceshi",
      sourceKey: "cp",
      sourceLabel: "拷贝漫画",
      mangaKey: "louhuaceshi",
      canonicalUrl: "https://www.copy4000.com/comic/louhuaceshi",
      name: "漏话测试漫画",
      location: "漏话测试漫画",
      authors: [],
      alreadyInFavorites: true,
      totalChapters: 1,
      downloadedChapters: 0,
      sections: [{ name: "单话", volumes: [] }],
    });

    render(<App />);

    // Trigger redownload from missing comic tile -> opens modal on import tab and parses cp:louhuaceshi
    const redownloadBtn = await screen.findByRole("button", {
      name: "在线重下 漏话测试漫画",
    });
    await user.click(redownloadBtn);
    await waitFor(() => {
      expect(parseMangaConUrlMock).toHaveBeenCalledWith(
        expect.objectContaining({ url: "cp:louhuaceshi" }),
      );
    });

    // Switch to 本地缺话 tab and fill selected gaps
    await user.click(screen.getByRole("tab", { name: /本地缺话/ }));
    const fillBtn = await screen.findByRole("button", {
      name: /补齐选中缺话 \(2\)/,
    });
    await user.click(fillBtn);
    await waitFor(() => {
      expect(queueMangaConUpdatesMock).toHaveBeenCalledWith(
        expect.objectContaining({
          includeLocalGaps: true,
          selectedVolumeIds: [501, 502],
        }),
      );
    });
  });

  it("后台下载暂停或存在暂缓任务时不循环触发书架扫描且仅静默同步新完成目录", async () => {
    let callCount = 0;
    getMangaConOverviewMock.mockImplementation(async () => {
      callCount += 1;
      const finishedTasks = callCount >= 2 ? 1 : 0;
      return {
        available: true,
        executableAvailable: true,
        databasePath: "C:\\Users\\Administrator\\AppData\\Local\\MangaCon3\\MangaCon.dat",
        executablePath: "E:\\漫画控\\MangaCon.exe",
        downloadFolder: "E:\\书架",
        isProcessRunning: false,
        isDownloaderPaused: true,
        totalTrackedMangas: 570,
        maxUpdateTick: 1730600000,
        webpToPng: false,
        pendingUpdates: [],
        localGaps: [],
        localGapsCount: 0,
        taskStatus: {
          totalTasks: 6,
          activeTasks: 5,
          finishedTasks,
          failedTasks: 0,
          totalErrors: 0,
          recentTasks: [],
          affectedLocations: ["婚纱之中待到花火散去", "未完成暂缓漫画A", "未完成暂缓漫画B"],
          recentlyFinishedLocations: finishedTasks > 0 ? ["婚纱之中待到花火散去"] : [],
        },
      };
    });

    render(<App />);

    const updateCenterBtn = await screen.findByRole("button", {
      name: /更新中心/,
    });
    await waitFor(() => {
      expect(updateCenterBtn).toHaveTextContent("暂缓 5");
    });
    expect(updateCenterBtn.querySelector(".spin-icon")).toBeNull();

    // Only newly finished folder is synced silently, without flipping header into "停止扫描"
    await waitFor(() => {
      expect(syncTargetedLibraryMock).toHaveBeenCalledTimes(1);
    });
    expect(syncTargetedLibraryMock).toHaveBeenCalledWith(
      expect.objectContaining({
        bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      }),
      { targetLocations: ["婚纱之中待到花火散去"] },
    );
    expect(screen.queryByRole("button", { name: "停止扫描" })).not.toBeInTheDocument();
  });

  it("支持在更新中心查看代理出口诊断并保存自定义代理端口", async () => {
    const user = userEvent.setup();
    getMangaNetworkProxyConfigMock.mockResolvedValue({
      mode: "system",
      customUrl: "",
    });
    checkMangaNetworkConnectivityMock.mockResolvedValue({
      proxyMode: "system",
      customProxyUrl: "",
      effectiveProxyUrl: "http://127.0.0.1:7897",
      egressIp: "24.249.245.205",
      egressRegion: "US",
      sources: [
        {
          key: "cp",
          label: "拷贝漫画",
          host: "www.copy20.com",
          reachable: true,
          latencyMs: 320,
          detail: "连接正常 (320ms)",
        },
        {
          key: "mhg_web",
          label: "漫画柜网页",
          host: "www.manhuagui.com",
          reachable: false,
          latencyMs: null,
          detail: "TLS 握手超时（出口 IP 被拦截或未走代理）",
        },
      ],
      diagnosticHint: "当前软件走代理 http://127.0.0.1:7897",
    });
    setMangaNetworkProxyConfigMock.mockResolvedValue({
      mode: "custom",
      customUrl: "socks5://127.0.0.1:10808",
    });

    render(<App />);

    const updateCenterBtn = await screen.findByRole("button", {
      name: /更新中心/,
    });
    await user.click(updateCenterBtn);

    const diagBtn = await screen.findByRole("button", { name: /代理与连通性/ });
    await user.click(diagBtn);

    expect(await screen.findByText(/24\.249\.245\.205/)).toBeInTheDocument();
    expect(screen.getByText(/TLS 握手超时/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "自定义端口" }));
    const proxyInput = screen.getByPlaceholderText(/http:\/\/127\.0\.0\.1:7897/);
    await user.type(proxyInput, "socks5://127.0.0.1:10808");
    await user.click(screen.getByRole("button", { name: "保存并检测" }));

    await waitFor(() => {
      expect(setMangaNetworkProxyConfigMock).toHaveBeenCalledWith({
        mode: "custom",
        customUrl: "socks5://127.0.0.1:10808",
      });
    });
  });

  it("删除书库漫画时会提示移入系统回收站并同步清理索引与追更任务", async () => {
    const user = userEvent.setup();
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });

    render(<App />);
    await screen.findAllByText("婚纱之中待到花火散去");

    await user.click(
      screen.getByRole("button", { name: "删除 婚纱之中待到花火散去" }),
    );
    expect(
      await screen.findByText(/本地漫画文件夹\/压缩包将移入系统回收站/),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/同时清理书库索引、封面缓存与关联追更下载任务/),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "确定" }));

    await waitFor(() => {
      expect(deleteLibraryComicMock).toHaveBeenCalledWith({
        databasePath: defaultLibraryPaths.databasePath,
        comicId: "local:a",
        bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
        extraRoots: [],
        deleteFiles: true,
      });
    });
    await waitFor(() => {
      expect(screen.queryByText("婚纱之中待到花火散去")).not.toBeInTheDocument();
    });
  });

  it("纯离线模式下冷启动等待后端策略就绪且零自动联网请求", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      let resolvePolicy!: (policy: {
        offlineMode: boolean;
        skipTankobonAutoUpdate: boolean;
      }) => void;
      getMangaConUpdatePolicyMock.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolvePolicy = resolve;
          }),
      );
      launchMangaConAppMock.mockResolvedValue({ pid: 4321 });

      render(<App />);
      await waitFor(() => {
        expect(getMangaConUpdatePolicyMock).toHaveBeenCalledTimes(1);
      });
      // Policy has not resolved yet: must not fire remote check prematurely
      expect(launchMangaConAppMock).not.toHaveBeenCalled();
      expect(checkLocalInstallerUpdatesMock).not.toHaveBeenCalled();
      expect(getMangaConUpdatePolicyMock).toHaveBeenCalledWith({
        mangaConDatabasePath: defaultLibraryPaths.databasePath,
      });

      await act(async () => {
        resolvePolicy({ offlineMode: true, skipTankobonAutoUpdate: true });
      });
      await vi.advanceTimersByTimeAsync(60 * 60 * 1000);
      expect(launchMangaConAppMock).not.toHaveBeenCalled();
      expect(checkLocalInstallerUpdatesMock).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("阅读期间屏蔽高频单页进度但保留 downloader-finished 终态并在退出阅读时立刻定向同步", async () => {
    const user = userEvent.setup();
    let emitWorkerEvent: ((event: MangaConWorkerEvent) => void) | undefined;
    listenMangaConWorkerEventMock.mockImplementation(async (cb) => {
      emitWorkerEvent = cb;
      return () => undefined;
    });
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLocalChaptersMock.mockResolvedValue([
      {
        id: "local:a::第01话",
        comicId: "local:a",
        title: "第01话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
        ordinal: 1,
        pageCount: 2,
        readProgressPage: 0,
        specialKind: "regular",
      },
    ]);
    listChapterPagesMock.mockResolvedValue([
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
    ]);

    render(<App />);
    await screen.findAllByText("婚纱之中待到花火散去");
    await waitFor(() => {
      expect(emitWorkerEvent).toBeDefined();
    });

    // Open reader directly (pausedUiUpdates = true)
    await user.click(
      screen.getByRole("button", { name: "直达阅读 婚纱之中待到花火散去" }),
    );
    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    const overviewCallsBeforeReadingEvents =
      getMangaConOverviewMock.mock.calls.length;
    expect(syncTargetedLibraryMock).not.toHaveBeenCalled();

    // High-frequency progress & terminal downloader-finished arrive during reading
    getMangaConOverviewMock.mockResolvedValue({
      available: true,
      executableAvailable: true,
      databasePath: "C:\\Users\\Administrator\\AppData\\Local\\MangaCon3\\MangaCon.dat",
      executablePath: "E:\\漫画控\\MangaCon.exe",
      downloadFolder: "E:\\书架",
      isProcessRunning: false,
      totalTrackedMangas: 570,
      maxUpdateTick: 1730600001,
      webpToPng: false,
      pendingUpdates: [],
      localGaps: [],
      localGapsCount: 0,
      taskStatus: {
        totalTasks: 1,
        activeTasks: 0,
        finishedTasks: 0,
        failedTasks: 0,
        totalErrors: 0,
        recentTasks: [],
        affectedLocations: ["阅读期间新下好的漫画"],
        recentlyFinishedLocations: ["阅读期间新下好的漫画"],
      },
    });

    act(() => {
      emitWorkerEvent?.({
        kind: "task-progress",
        isRunning: true,
        taskProgress: { taskId: 1, downloadedPages: 3, totalPages: 20 },
      });
      emitWorkerEvent?.({
        kind: "downloader-finished",
        isRunning: false,
      });
    });

    // Must remain quiet while reader is open
    expect(getMangaConOverviewMock.mock.calls.length).toBe(
      overviewCallsBeforeReadingEvents,
    );
    expect(syncTargetedLibraryMock).not.toHaveBeenCalled();

    // Closing reader must immediately reconcile overview and trigger targeted sync
    await user.click(screen.getByRole("button", { name: "返回书库" }));
    await waitFor(() => {
      expect(getMangaConOverviewMock.mock.calls.length).toBeGreaterThan(
        overviewCallsBeforeReadingEvents,
      );
    });
    await waitFor(() => {
      expect(syncTargetedLibraryMock).toHaveBeenCalledWith(
        expect.objectContaining({
          bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
        }),
        { targetLocations: ["阅读期间新下好的漫画"] },
      );
    });
  });

  it("useLibrarySession 拦截乱序保存进度/阅读偏好回写、切书架旧 reloadLibrary 及卸载监听泄漏", async () => {
    const showToast = vi.fn();
    const confirm = vi.fn().mockResolvedValue(true);
    const unlistenScanSpy = vi.fn();
    let resolveScanListen!: (fn: () => void) => void;
    listenScanProgressMock.mockImplementationOnce(
      () =>
        new Promise<() => void>((resolve) => {
          resolveScanListen = resolve;
        }),
    );

    const baseComic: LibraryComic = { ...loadedComics[0], readProgressPage: 0 };
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [baseComic],
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [baseComic],
      baselineCompleted: true,
    });

    const { result, unmount } = renderHook(() =>
      useLibrarySession(showToast, confirm),
    );
    await waitFor(() => {
      expect(result.current.comics).toHaveLength(1);
    });

    // 1. Out-of-order saveProgress: older slow response (page 1) must not overwrite newer page 5
    let resolveSlowSave!: (comic: LibraryComic | null) => void;
    let resolveFastSave!: (comic: LibraryComic | null) => void;
    saveReadProgressMock
      .mockImplementationOnce(
        () =>
          new Promise<LibraryComic | null>((resolve) => {
            resolveSlowSave = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<LibraryComic | null>((resolve) => {
            resolveFastSave = resolve;
          }),
      );

    let p1!: Promise<void>;
    let p2!: Promise<void>;
    act(() => {
      p1 = result.current.readerService.saveProgress!(
        baseComic.id,
        "local:a::第01话",
        1,
      );
      p2 = result.current.readerService.saveProgress!(
        baseComic.id,
        "local:a::第01话",
        5,
      );
    });
    await act(async () => {
      resolveFastSave({ ...baseComic, readProgressPage: 5 });
      await p2;
    });
    expect(result.current.comics[0].readProgressPage).toBe(5);

    await act(async () => {
      resolveSlowSave({ ...baseComic, readProgressPage: 1 });
      await p1;
    });
    expect(result.current.comics[0].readProgressPage).toBe(5);

    // 2. Out-of-order handleReaderPrefs: slow first response must not overwrite newer mode or newer page
    let resolveSlowPrefs!: (comic: LibraryComic | null) => void;
    let resolveFastPrefs!: (comic: LibraryComic | null) => void;
    setReaderPrefsMock
      .mockImplementationOnce(
        () =>
          new Promise<LibraryComic | null>((resolve) => {
            resolveSlowPrefs = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<LibraryComic | null>((resolve) => {
            resolveFastPrefs = resolve;
          }),
      );

    let pref1!: Promise<void>;
    let pref2!: Promise<void>;
    act(() => {
      pref1 = result.current.handleReaderPrefs({
        ...baseComic,
        readMode: "scroll",
      });
      pref2 = result.current.handleReaderPrefs({
        ...baseComic,
        readMode: "spread",
      });
    });
    await act(async () => {
      resolveFastPrefs({
        ...baseComic,
        readProgressPage: 0,
        readMode: "spread",
      });
      await pref2;
    });
    expect(result.current.comics[0].readMode).toBe("spread");
    expect(result.current.comics[0].readProgressPage).toBe(5);

    await act(async () => {
      resolveSlowPrefs({
        ...baseComic,
        readProgressPage: 0,
        readMode: "scroll",
      });
      await pref1;
    });
    expect(result.current.comics[0].readMode).toBe("spread");
    expect(result.current.comics[0].readProgressPage).toBe(5);

    // 3. reloadLibrary epoch guard: stale loadLibrary from previous bookshelf is ignored after applyPaths
    const newShelfComic: LibraryComic = {
      ...baseComic,
      id: "local:new-shelf",
      name: "新书架漫画",
    };
    let resolveStaleReload!: (val: Awaited<ReturnType<typeof loadLibrary>>) => void;
    loadLibraryMock
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveStaleReload = resolve;
          }),
      )
      .mockResolvedValueOnce({
        bookshelfRoot: "F:\\新书架",
        databasePath: "F:\\新书架\\manga-library.sqlite",
        comics: [newShelfComic],
        baselineCompleted: true,
      });
    scanLibraryMock.mockResolvedValueOnce({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: "F:\\新书架",
      databasePath: "F:\\新书架\\manga-library.sqlite",
      comics: [newShelfComic],
      baselineCompleted: true,
    });

    let reloadPromise!: Promise<void>;
    act(() => {
      reloadPromise = result.current.reloadLibrary();
      result.current.applyPaths({
        bookshelfRoot: "F:\\新书架",
        databasePath: "F:\\新书架\\manga-library.sqlite",
        extraRoots: [],
      });
    });
    await waitFor(() => {
      expect(result.current.comics[0]?.id).toBe("local:new-shelf");
    });
    await act(async () => {
      resolveStaleReload({
        bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
        databasePath: defaultLibraryPaths.databasePath,
        comics: [baseComic],
        baselineCompleted: true,
      });
      await reloadPromise;
    });
    expect(result.current.comics[0]?.id).toBe("local:new-shelf");

    // 4. listenScanProgress resolves after unmount -> immediately calls unlisten()
    unmount();
    resolveScanListen(unlistenScanSpy);
    await waitFor(() => {
      expect(unlistenScanSpy).toHaveBeenCalledTimes(1);
    });
  });

  it("useLibrarySession 持久化单书扩展阅读偏好（spreadOffset/imageFilter/scrollWidth）并支持单本散图打包 .cbz 自动刷新", async () => {
    const showToast = vi.fn();
    const confirm = vi.fn().mockResolvedValue(true);
    const baseComic: LibraryComic = { ...loadedComics[0] };
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [baseComic],
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [baseComic],
      baselineCompleted: true,
    });
    setReaderPrefsMock.mockResolvedValue({
      ...baseComic,
      readMode: "spread",
      spreadOffset: true,
      imageFilter: "warm",
      scrollWidth: 80,
      prefsCustomized: true,
    });
    packLooseChaptersToCbzMock.mockResolvedValue({
      packedComics: 1,
      packedChapters: 2,
      skippedActiveChapters: 0,
    });
    scanLocalChaptersMock.mockResolvedValue([
      {
        id: "local:a::第01话.cbz",
        comicId: "local:a",
        title: "第01话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第01话.cbz",
        ordinal: 1,
        pageCount: 12,
        readProgressPage: 0,
        specialKind: "regular",
      },
    ]);

    const { result } = renderHook(() => useLibrarySession(showToast, confirm));
    await waitFor(() => {
      expect(result.current.comics).toHaveLength(1);
    });

    await act(async () => {
      await result.current.handleReaderPrefs({
        ...baseComic,
        readMode: "spread",
        spreadOffset: true,
        imageFilter: "warm",
        scrollWidth: 80,
        prefsCustomized: true,
      });
    });

    expect(setReaderPrefsMock).toHaveBeenCalledWith({
      databasePath: defaultLibraryPaths.databasePath,
      comicId: baseComic.id,
      readingDirection: "ltr",
      fitMode: "contain",
      readMode: "spread",
      spreadOffset: true,
      imageFilter: "warm",
      scrollWidth: 80,
    });
    expect(result.current.comics[0]).toMatchObject({
      readMode: "spread",
      spreadOffset: true,
      imageFilter: "warm",
      scrollWidth: 80,
      prefsCustomized: true,
    });

    const loadCallsBeforePack = loadLibraryMock.mock.calls.length;
    const extraRootComic: LibraryComic = {
      ...baseComic,
      id: "local:f:/扩展书架/迷宫饭",
      name: "迷宫饭",
      localPath: "F:\\扩展书架\\迷宫饭",
    };
    act(() => {
      result.current.applyPaths({
        ...defaultLibraryPaths,
        extraRoots: ["F:\\扩展书架"],
      });
    });
    await waitFor(() => {
      expect(result.current.paths.extraRoots).toEqual(["F:\\扩展书架"]);
    });

    await act(async () => {
      await result.current.handlePackComicToCbz(extraRootComic);
    });
    expect(packLooseChaptersToCbzMock).toHaveBeenCalledWith({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      extraRoots: ["F:\\扩展书架"],
      comicId: extraRootComic.id,
    });
    expect(scanLocalChaptersMock).toHaveBeenCalledWith({
      comicId: extraRootComic.id,
      comicDirectory: extraRootComic.localPath,
      databasePath: defaultLibraryPaths.databasePath,
      force: true,
    });
    expect(loadLibraryMock.mock.calls.length).toBeGreaterThan(loadCallsBeforePack);
  });

  it("支持打开侧边栏阅读统计面板并点击历史时间线一键续读指定章节", async () => {
    const user = userEvent.setup();
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    getReadingInsightsMock.mockResolvedValue({
      totalComics: 1,
      completedComics: 0,
      readingComics: 1,
      unreadComics: 0,
      favoritedComics: 1,
      totalChapters: 2,
      readChapters: 1,
      totalBookmarks: 3,
      recentHistory: [
        {
          id: 42,
          comicId: "local:a",
          comicName: "婚纱之中待到花火散去",
          coverPath: loadedComics[0].coverPath,
          chapterId: "local:a::第02话",
          chapterTitle: "第02话",
          pageIndex: 0,
          totalPages: 2,
          readAt: "2026-12-03 22:00:00",
        },
      ],
      topAuthors: [{ author: "测试作者", comicCount: 1, readComicCount: 1 }],
      topTags: [{ tag: "测试作者", comicCount: 1 }],
      dailyActivity: [
        { date: "2026-12-03", chaptersTouched: 1, pagesRead: 20 },
      ],
    });
    scanLocalChaptersMock.mockResolvedValue([
      {
        id: "local:a::第01话",
        comicId: "local:a",
        title: "第01话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
        ordinal: 1,
        pageCount: 2,
        readProgressPage: 1,
        specialKind: "regular",
      },
      {
        id: "local:a::第02话",
        comicId: "local:a",
        title: "第02话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第02话",
        ordinal: 2,
        pageCount: 2,
        readProgressPage: 0,
        specialKind: "regular",
      },
    ]);
    listChapterPagesMock.mockResolvedValue([
      "E:\\书架\\婚纱之中待到花火散去\\第02话\\001.jpg",
      "E:\\书架\\婚纱之中待到花火散去\\第02话\\002.jpg",
    ]);

    render(<App />);
    await screen.findAllByText("婚纱之中待到花火散去");

    await user.click(screen.getByRole("button", { name: "阅读统计" }));
    expect(
      await screen.findByRole("heading", { name: "阅读统计与足迹" }),
    ).toBeInTheDocument();

    await user.click(
      await screen.findByRole("button", {
        name: "续读 婚纱之中待到花火散去 第02话",
      }),
    );

    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();
  });

  it("useLibrarySession 合并文件事件，全扫结束后串行补扫并在卸载时清理", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const showToast = vi.fn();
      const confirm = vi.fn().mockResolvedValue(true);
      const fsUnlistenSpy = vi.fn();
      let emitFsChanged: ((payload: { changedPaths: string[] }) => void) | undefined;

      listenLibraryFsChangedMock.mockImplementationOnce(async (handler) => {
        emitFsChanged = handler;
        return fsUnlistenSpy;
      });
      loadLibraryMock.mockResolvedValue({
        bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
        databasePath: defaultLibraryPaths.databasePath,
        comics: loadedComics,
        baselineCompleted: true,
      });
      scanLibraryMock.mockResolvedValue({
        scanned: 1,
        added: 0,
        updated: 0,
        unchanged: 1,
        missing: 0,
        bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
        databasePath: defaultLibraryPaths.databasePath,
        comics: loadedComics,
        baselineCompleted: true,
      });

      const { result, unmount } = renderHook(() =>
        useLibrarySession(showToast, confirm),
      );
      await waitFor(() => {
        expect(emitFsChanged).toBeDefined();
        expect(scanLibraryMock).toHaveBeenCalledTimes(1);
      });

      // Emit burst of FS change events -> debounced into a single targeted delta sync (NOT full scanLibrary)
      const newComic: LibraryComic = {
        ...loadedComics[0],
        id: "local:fs-added",
        name: "外部拖入新漫画",
        location: "外部拖入新漫画",
      };
      const existingRefBefore = result.current.comics[0];
      syncTargetedLibraryDeltaMock.mockResolvedValueOnce({
        upserted: [newComic],
        deletedIds: [],
        scanned: 1,
        updated: 1,
        missing: 0,
      });

      act(() => {
        emitFsChanged?.({ changedPaths: ["E:\\书架\\外部拖入新漫画\\第01话"] });
        emitFsChanged?.({ changedPaths: ["E:\\书架\\外部拖入新漫画\\第02话"] });
      });

      // Before debounce elapses -> no delta sync yet
      expect(syncTargetedLibraryDeltaMock).not.toHaveBeenCalled();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(FS_CHANGE_DEBOUNCE_MS + 50);
      });
      await waitFor(() => {
        expect(syncTargetedLibraryDeltaMock).toHaveBeenCalledTimes(1);
      });
      expect(syncTargetedLibraryDeltaMock).toHaveBeenCalledWith(
        [
          "E:\\书架\\外部拖入新漫画\\第01话",
          "E:\\书架\\外部拖入新漫画\\第02话",
        ],
        defaultLibraryPaths.bookshelfRoot,
        [],
      );
      expect(scanLibraryMock).toHaveBeenCalledTimes(1);
      expect(result.current.comics).toHaveLength(2);
      // Unchanged existing comic keeps exact object reference so WeakMap search cache is preserved
      expect(
        result.current.comics.find((c) => c.id === existingRefBefore.id),
      ).toBe(existingRefBefore);

      // Queue changes during a full scan and drain once the full snapshot is committed.
      let resolveFullScan!: (val: Awaited<ReturnType<typeof scanLibraryFull>>) => void;
      scanLibraryFullMock.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveFullScan = resolve;
          }),
      );
      let fullScanPromise!: Promise<void>;
      act(() => {
        fullScanPromise = result.current.handleFullScanLibrary();
      });
      act(() => {
        emitFsChanged?.({ changedPaths: ["E:\\书架\\外部拖入新漫画\\第03话"] });
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(FS_CHANGE_DEBOUNCE_MS + 100);
      });
      expect(syncTargetedLibraryDeltaMock).toHaveBeenCalledTimes(1);
      expect(scanLibraryMock).toHaveBeenCalledTimes(1);

      await act(async () => {
        resolveFullScan({
          scanned: 2,
          added: 0,
          updated: 0,
          unchanged: 2,
          missing: 0,
          bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
          databasePath: defaultLibraryPaths.databasePath,
          comics: [...loadedComics, newComic],
          baselineCompleted: true,
        });
        await fullScanPromise;
      });
      expect(syncTargetedLibraryDeltaMock).toHaveBeenCalledTimes(2);
      expect(syncTargetedLibraryDeltaMock.mock.calls[1][0]).toEqual([
        "E:\\书架\\外部拖入新漫画\\第03话",
      ]);

      let releaseDelta!: (delta: Awaited<ReturnType<typeof syncTargetedLibraryDelta>>) => void;
      syncTargetedLibraryDeltaMock.mockImplementationOnce(() =>
        new Promise((resolve) => { releaseDelta = resolve; }),
      );
      const changed = { changedPaths: ["E:\\书架\\外部拖入新漫画\\第04话"] };
      const emitAndWait = async () => {
        await act(async () => {
          emitFsChanged?.(changed);
          await vi.advanceTimersByTimeAsync(FS_CHANGE_DEBOUNCE_MS + 50);
        });
      };
      await emitAndWait();
      await emitAndWait();
      expect(syncTargetedLibraryDeltaMock).toHaveBeenCalledTimes(3);
      const patch = { upserted: [newComic], deletedIds: [], scanned: 1, updated: 1, missing: 0 };
      syncTargetedLibraryDeltaMock.mockResolvedValueOnce({
        ...patch, upserted: [{ ...newComic, name: "新标题" }],
      });
      await act(async () => releaseDelta(patch));
      expect(syncTargetedLibraryDeltaMock).toHaveBeenCalledTimes(4);
      expect(result.current.comics.find((c) => c.id === newComic.id)?.name).toBe("新标题");

      syncTargetedLibraryDeltaMock.mockRejectedValueOnce(new Error("文件写入中")).mockResolvedValueOnce(patch);
      await emitAndWait();
      await act(async () => { await vi.advanceTimersByTimeAsync(FS_CHANGE_DEBOUNCE_MS + 50); });
      expect(syncTargetedLibraryDeltaMock).toHaveBeenCalledTimes(6);
      expect(syncTargetedLibraryDeltaMock.mock.calls[5][0]).toEqual(changed.changedPaths);

      // Unmount cleans up FS listener immediately
      unmount();
      expect(fsUnlistenSpy).toHaveBeenCalledTimes(1);

      // StrictMode race: listener resolves after unmount -> immediately invokes unlisten
      const lateUnlisten = vi.fn();
      let resolveLateFs!: (fn: () => void) => void;
      listenLibraryFsChangedMock.mockImplementationOnce(
        () =>
          new Promise<() => void>((resolve) => {
            resolveLateFs = resolve;
          }),
      );
      const secondHook = renderHook(() => useLibrarySession(showToast, confirm));
      secondHook.unmount();
      resolveLateFs(lateUnlisten);
      await waitFor(() => {
        expect(lateUnlisten).toHaveBeenCalledTimes(1);
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("UrlImportPanel 对超过 200 话的漫画章节列表分块按需展开渲染", async () => {
    const user = userEvent.setup();
    const volumes = Array.from({ length: 245 }, (_, idx) => ({
      key: `vol-${idx + 1}`,
      title: `第${idx + 1}话`,
      alreadyDownloaded: false,
      alreadyQueued: false,
    }));
    parseMangaConUrlMock.mockResolvedValue({
      uri: "cp:long-series",
      sourceKey: "cp",
      sourceLabel: "拷贝漫画",
      mangaKey: "long-series",
      canonicalUrl: "https://www.copy4000.com/comic/long-series",
      name: "超长连载测试漫",
      location: "超长连载测试漫",
      authors: ["测试作者"],
      finished: false,
      alreadyInFavorites: false,
      totalChapters: 245,
      downloadedChapters: 0,
      sections: [{ name: "单话", volumes }],
    });

    render(<App />);
    await user.click(await screen.findByRole("button", { name: "网址导入" }));
    const urlInput = await screen.findByPlaceholderText(/粘贴漫画详情页网址/);
    await user.type(urlInput, "https://www.copy4000.com/comic/long-series");
    await user.click(screen.getByRole("button", { name: "解析章节" }));

    expect(await screen.findByText("超长连载测试漫")).toBeInTheDocument();
    expect(screen.getByText("已显示 200 / 245 话")).toBeInTheDocument();
    expect(screen.queryByText("第245话")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "展开全部 (245 话)" }));
    expect(screen.getByText("第245话")).toBeInTheDocument();
  });

  it("useLibrarySession 透传外部选图/剪贴板封面、书单重命名/排序及 writeComicInfo 标志", async () => {
    const showToast = vi.fn();
    const confirm = vi.fn().mockResolvedValue(true);
    const baseComic: LibraryComic = { ...loadedComics[0] };
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [baseComic],
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: [baseComic],
      baselineCompleted: true,
    });
    listCollectionsMock.mockResolvedValue([
      {
        id: "col-1",
        name: "旧名",
        sortOrder: 1,
        comicCount: 1,
        createdAt: "2026-12-01",
      },
      {
        id: "col-2",
        name: "次席",
        sortOrder: 2,
        comicCount: 0,
        createdAt: "2026-12-02",
      },
    ]);
    pickCoverImageFileMock.mockResolvedValue("D:\\Covers\\poster.webp");
    setComicCoverMock.mockResolvedValue({
      ...baseComic,
      coverPath: "E:\\书架\\.manga-library\\covers\\poster.webp",
    });
    setComicCoverBytesMock.mockResolvedValue({
      ...baseComic,
      coverPath: "E:\\书架\\.manga-library\\covers\\clip.png",
    });
    renameCollectionMock.mockResolvedValue({
      id: "col-1",
      name: "新名字",
      sortOrder: 1,
      comicCount: 1,
      createdAt: "2026-12-01",
    });
    reorderCollectionsMock.mockResolvedValue([
      {
        id: "col-2",
        name: "次席",
        sortOrder: 1,
        comicCount: 0,
        createdAt: "2026-12-02",
      },
      {
        id: "col-1",
        name: "新名字",
        sortOrder: 2,
        comicCount: 1,
        createdAt: "2026-12-01",
      },
    ]);
    updateComicMetadataMock.mockResolvedValue({
      ...baseComic,
      author: "新作者",
    });

    const { result } = renderHook(() => useLibrarySession(showToast, confirm));
    await waitFor(() => {
      expect(result.current.collections).toHaveLength(2);
    });

    await act(async () => {
      await result.current.handlePickExternalCover(baseComic);
    });
    expect(pickCoverImageFileMock).toHaveBeenCalledTimes(1);
    expect(setComicCoverMock).toHaveBeenCalledWith(
      expect.objectContaining({
        comicId: baseComic.id,
        sourcePath: "D:\\Covers\\poster.webp",
      }),
    );

    await act(async () => {
      await result.current.handleSetComicCoverBytes(baseComic, [1, 2, 3, 4]);
    });
    expect(setComicCoverBytesMock).toHaveBeenCalledWith(
      expect.objectContaining({
        comicId: baseComic.id,
        imageBytes: [1, 2, 3, 4],
      }),
    );

    await act(async () => {
      await result.current.handleRenameCollection("col-1", "新名字");
    });
    expect(renameCollectionMock).toHaveBeenCalledWith({
      databasePath: defaultLibraryPaths.databasePath,
      collectionId: "col-1",
      name: "新名字",
    });
    expect(result.current.collections[0].name).toBe("新名字");

    await act(async () => {
      await result.current.handleReorderCollections(["col-2", "col-1"]);
    });
    expect(reorderCollectionsMock).toHaveBeenCalledWith({
      databasePath: defaultLibraryPaths.databasePath,
      collectionIds: ["col-2", "col-1"],
    });
    expect(result.current.collections.map((c) => c.id)).toEqual([
      "col-2",
      "col-1",
    ]);

    await act(async () => {
      await result.current.handleSaveMetadata(baseComic, {
        name: baseComic.name,
        author: "新作者",
        tags: "奇幻",
        writeComicInfo: true,
      });
    });
    expect(updateComicMetadataMock).toHaveBeenCalledWith(
      expect.objectContaining({
        comicId: baseComic.id,
        author: "新作者",
        writeComicInfo: true,
      }),
    );
  });

  it("切换浅色/暗色主题时同步更新 document.documentElement.dataset.theme 与根容器类名", async () => {
    const user = userEvent.setup();
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });

    const { container } = render(<App />);
    expect(
      await screen.findByRole("button", { name: "查看 婚纱之中待到花火散去" }),
    ).toBeInTheDocument();

    expect(document.documentElement.dataset.theme).toBe("light");
    expect(container.querySelector("main.app-shell.theme-light")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "设置" }));
    const themeTrigger = await screen.findByRole("combobox", {
      name: "界面外观",
    });
    await user.click(themeTrigger);
    await user.click(screen.getByRole("option", { name: "夜间" }));

    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(container.querySelector("main.app-shell.theme-dark")).toBeInTheDocument();

    // Switch back to light using keyboard navigation
    themeTrigger.focus();
    await user.keyboard("{ArrowDown}{ArrowUp}{Enter}");
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(container.querySelector("main.app-shell.theme-light")).toBeInTheDocument();
  });

  it("当回收站不可用 (RECYCLE_BIN_UNAVAILABLE) 时弹出危险二次确认框，仅确认后才强制永久删除", async () => {
    const user = userEvent.setup();
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLocalChaptersMock.mockResolvedValue([]);

    // First attempt throws RECYCLE_BIN_UNAVAILABLE, second forced call succeeds
    deleteLibraryComicMock
      .mockRejectedValueOnce(
        new Error("RECYCLE_BIN_UNAVAILABLE: 网络盘不支持系统回收站"),
      )
      .mockResolvedValueOnce({
        deletedDiskFiles: true,
        deletedDiskPath: loadedComics[0].localPath,
        removedMangaconEntries: 0,
        cancelledTasks: 0,
      });

    render(<App />);
    await user.click(
      await screen.findByRole("button", { name: "查看 婚纱之中待到花火散去" }),
    );
    await user.click(await screen.findByRole("button", { name: "更多操作" }));
    await user.click(screen.getByRole("menuitem", { name: /删除漫画/ }));

    // Step 1: initial normal confirm dialog
    await user.click(screen.getByRole("button", { name: "确定" }));

    // Step 2: danger secondary confirmation dialog appears
    const dangerDialog = await screen.findByRole("dialog", {
      name: "确认永久删除本地文件",
    });
    expect(dangerDialog).toHaveAttribute("data-danger", "true");
    expect(
      screen.getByText(/不支持 Windows 回收站，删除后无法恢复/),
    ).toBeInTheDocument();

    // Confirm permanent deletion -> retries with forcePermanentDelete: true
    await user.click(screen.getByRole("button", { name: "确认永久删除" }));

    await waitFor(() => {
      expect(deleteLibraryComicMock).toHaveBeenCalledTimes(2);
    });
    expect(deleteLibraryComicMock).toHaveBeenNthCalledWith(2, {
      databasePath: defaultLibraryPaths.databasePath,
      comicId: "local:a",
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      extraRoots: [],
      deleteFiles: true,
      forcePermanentDelete: true,
    });
  });

  it("主弹窗激活时为侧边栏与主内容区设置 inert，关闭后解除", async () => {
    const user = userEvent.setup();
    loadLibraryMock.mockResolvedValue({
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });
    scanLibraryMock.mockResolvedValue({
      scanned: 1,
      added: 0,
      updated: 0,
      unchanged: 1,
      missing: 0,
      bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
      databasePath: defaultLibraryPaths.databasePath,
      comics: loadedComics,
      baselineCompleted: true,
    });

    const { container } = render(<App />);
    expect(
      await screen.findByRole("button", { name: "查看 婚纱之中待到花火散去" }),
    ).toBeInTheDocument();

    const sidebar = container.querySelector("aside.sidebar") as HTMLElement;
    const content = container.querySelector("section.content-shell") as HTMLElement;
    expect(sidebar.hasAttribute("inert")).toBe(false);
    expect(content.hasAttribute("inert")).toBe(false);

    await user.click(screen.getByRole("button", { name: "阅读统计" }));
    await screen.findByRole("dialog", { name: "阅读统计与足迹" });
    expect(sidebar.hasAttribute("inert")).toBe(true);
    expect(content.hasAttribute("inert")).toBe(true);

    await user.click(screen.getByRole("button", { name: "完成" }));
    await waitFor(() => {
      expect(sidebar.hasAttribute("inert")).toBe(false);
      expect(content.hasAttribute("inert")).toBe(false);
    });
  });
});
