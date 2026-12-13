import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  checkLocalInstallerUpdates,
  compactLibraryDatabase,
  configureLanServer,
  databaseStorageStats,
  exportLibraryBackup,
  getDesktopIntegrationPrefs,
  getLanServerStatus,
  importLibraryBackup,
  libraryCacheStats,
  listenWebpSlimProgress,
  openLocalInstaller,
  openPath,
  packLooseChaptersToCbz,
  pickDirectory,
  setDesktopIntegrationPrefs,
  setMangaConUpdatePolicy,
  slimComicsToWebpCbz,
} from "../../lib/api";
import { defaultLibraryPaths } from "../../lib/defaults";
import type { WebpSlimProgress } from "../../lib/types";
import { SettingsView } from "./SettingsView";

vi.mock("../../lib/api", () => ({
  getAppVersion: vi.fn(),
  checkLocalInstallerUpdates: vi.fn(),
  openLocalInstaller: vi.fn(),
  pickDirectory: vi.fn(),
  openPath: vi.fn(),
  packLooseChaptersToCbz: vi.fn(),
  slimComicsToWebpCbz: vi.fn(),
  listenWebpSlimProgress: vi.fn().mockResolvedValue(() => undefined),
  isRecycleBinUnavailableError: (cause: unknown) =>
    String(cause instanceof Error ? cause.message : cause ?? "").includes(
      "RECYCLE_BIN_UNAVAILABLE:",
    ),
  getDesktopIntegrationPrefs: vi.fn().mockResolvedValue({
    closeToTray: true,
    autoStart: false,
    startMinimizedToTray: true,
  }),
  setDesktopIntegrationPrefs: vi.fn().mockImplementation(async (p) => p),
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
  libraryCacheStats: vi.fn(),
  clearLibraryCache: vi.fn(),
  databaseStorageStats: vi.fn(),
  compactLibraryDatabase: vi.fn(),
  exportLibraryBackup: vi.fn(),
  importLibraryBackup: vi.fn(),
  getMangaConUpdatePolicy: vi.fn().mockResolvedValue({
    offlineMode: false,
    skipTankobonAutoUpdate: true,
  }),
  setMangaConUpdatePolicy: vi.fn().mockImplementation(async (p) => p),
}));

const checkLocalInstallerUpdatesMock = vi.mocked(checkLocalInstallerUpdates);
const openLocalInstallerMock = vi.mocked(openLocalInstaller);
const pickDirectoryMock = vi.mocked(pickDirectory);
const openPathMock = vi.mocked(openPath);
const packLooseChaptersToCbzMock = vi.mocked(packLooseChaptersToCbz);
const slimComicsToWebpCbzMock = vi.mocked(slimComicsToWebpCbz);
const listenWebpSlimProgressMock = vi.mocked(listenWebpSlimProgress);
const getDesktopIntegrationPrefsMock = vi.mocked(getDesktopIntegrationPrefs);
const setDesktopIntegrationPrefsMock = vi.mocked(setDesktopIntegrationPrefs);
const getLanServerStatusMock = vi.mocked(getLanServerStatus);
const configureLanServerMock = vi.mocked(configureLanServer);
const libraryCacheStatsMock = vi.mocked(libraryCacheStats);
const databaseStorageStatsMock = vi.mocked(databaseStorageStats);
const compactLibraryDatabaseMock = vi.mocked(compactLibraryDatabase);
const exportLibraryBackupMock = vi.mocked(exportLibraryBackup);
const importLibraryBackupMock = vi.mocked(importLibraryBackup);

describe("SettingsView version & local update", () => {
  afterEach(() => {
    cleanup();
    window.localStorage.clear();
  });

  beforeEach(() => {
    checkLocalInstallerUpdatesMock.mockReset();
    openLocalInstallerMock.mockReset();
    pickDirectoryMock.mockReset();
    openPathMock.mockReset();
    packLooseChaptersToCbzMock.mockReset();
    slimComicsToWebpCbzMock.mockReset();
    listenWebpSlimProgressMock.mockReset();
    listenWebpSlimProgressMock.mockResolvedValue(() => undefined);
    getDesktopIntegrationPrefsMock.mockReset();
    getDesktopIntegrationPrefsMock.mockResolvedValue({
      closeToTray: true,
      autoStart: false,
      startMinimizedToTray: true,
    });
    setDesktopIntegrationPrefsMock.mockReset();
    setDesktopIntegrationPrefsMock.mockImplementation(async (p) => p);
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
    libraryCacheStatsMock.mockReset();
    databaseStorageStatsMock.mockReset();
    compactLibraryDatabaseMock.mockReset();
    exportLibraryBackupMock.mockReset();
    importLibraryBackupMock.mockReset();
    pickDirectoryMock.mockResolvedValue(null);
    openPathMock.mockResolvedValue(undefined);
  });

  it("shows version and reports when a newer installer is found", async () => {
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
      packages: [
        {
          path: "D:\\Grisia Studio\\Manga Library\\release\\Manga Library_2.1.0_x64-setup.exe",
          fileName: "Manga Library_2.1.0_x64-setup.exe",
          version: "2.1.0",
          isNewer: true,
        },
      ],
      searchedDirs: ["D:\\Grisia Studio\\Manga Library\\release"],
    });
    openLocalInstallerMock.mockResolvedValue(undefined);

    render(
      <SettingsView paths={defaultLibraryPaths} appVersion="2.0.0" />,
    );

    expect(screen.getByTestId("app-version")).toHaveTextContent("v2.0.0");
    expect(screen.getByLabelText("书架路径")).toHaveValue(
      defaultLibraryPaths.bookshelfRoot,
    );
    expect(screen.getByRole("button", { name: "选择文件夹" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "保存路径" })).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "书架" })).toBeInTheDocument();
    expect(screen.queryByText(/引擎/)).not.toBeInTheDocument();
    expect(screen.queryByText(/漫画控/)).not.toBeInTheDocument();
    expect(screen.getByText("仅读取本地文件夹，不会修改或删除文件。")).toBeInTheDocument();
    expect(screen.queryByText(/qingyou0420\/MangaShelf/)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "检查更新" }));

    await waitFor(() => {
      expect(screen.getByTestId("update-latest-version")).toHaveTextContent(
        "v2.1.0",
      );
    });

    await user.click(screen.getByRole("button", { name: "下载并安装" }));
    await waitFor(() => {
      expect(openLocalInstallerMock).toHaveBeenCalledWith(
        "D:\\Grisia Studio\\Manga Library\\release\\Manga Library_2.1.0_x64-setup.exe",
      );
    });
  });

  it("shows empty state when no installer packages exist", async () => {
    const user = userEvent.setup();
    checkLocalInstallerUpdatesMock.mockResolvedValue({
      currentVersion: "2.0.0",
      hasUpdate: false,
      latest: null,
      packages: [],
      searchedDirs: ["D:\\Grisia Studio\\Manga Library\\release"],
    });

    render(
      <SettingsView paths={defaultLibraryPaths} appVersion="2.0.0" />,
    );

    await user.click(screen.getByRole("button", { name: "检查更新" }));

    await waitFor(() => {
      expect(screen.getByTestId("update-status")).toHaveTextContent(
        "未找到更新包",
      );
    });
  });

  it("picks a bookshelf folder and saves the derived index path", async () => {
    const user = userEvent.setup();
    const onSavePaths = vi.fn();
    pickDirectoryMock.mockResolvedValue("D:\\Comics");

    render(
      <SettingsView
        paths={defaultLibraryPaths}
        appVersion="2.0.0"
        onSavePaths={onSavePaths}
      />,
    );

    await user.click(screen.getByRole("button", { name: "选择文件夹" }));
    await waitFor(() => {
      expect(onSavePaths).toHaveBeenCalledWith({
        bookshelfRoot: "D:\\Comics",
        databasePath: "D:\\Comics\\manga-library.sqlite",
        extraRoots: [],
      });
    });
  });

  it("inspects and compacts library SQLite database storage", async () => {
    const user = userEvent.setup();
    databaseStorageStatsMock.mockResolvedValue({
      fileBytes: 50 * 1024 * 1024,
      freeBytes: 38 * 1024 * 1024,
      freedBytes: 0,
    });
    compactLibraryDatabaseMock.mockResolvedValue({
      fileBytes: 12 * 1024 * 1024,
      freeBytes: 0,
      freedBytes: 38 * 1024 * 1024,
    });

    render(
      <SettingsView paths={defaultLibraryPaths} appVersion="3.0.0" />,
    );

    await user.click(screen.getByRole("button", { name: "查看索引库体积" }));
    await waitFor(() => {
      expect(screen.getByTestId("db-storage-stats")).toHaveTextContent(
        "索引库体积 50.0 MB",
      );
    });

    await user.click(screen.getByRole("button", { name: "压缩优化索引库" }));
    await waitFor(() => {
      expect(compactLibraryDatabaseMock).toHaveBeenCalledWith({
        databasePath: defaultLibraryPaths.databasePath,
      });
    });
    expect(screen.getByText(/已回收 38\.0 MB 空间/)).toBeInTheDocument();
  });

  it("toggles offline mode and skip-tankobon update policies", async () => {
    const user = userEvent.setup();
    const onUpdatePolicyChange = vi.fn();
    render(
      <SettingsView
        paths={defaultLibraryPaths}
        appVersion="3.1.5"
        onUpdatePolicyChange={onUpdatePolicyChange}
      />,
    );

    const offlineCheckbox = screen.getByLabelText("纯离线模式");
    expect(offlineCheckbox).not.toBeChecked();
    await user.click(offlineCheckbox);
    expect(offlineCheckbox).toBeChecked();
    expect(onUpdatePolicyChange).toHaveBeenCalledWith({
      offlineMode: true,
      skipTankobonAutoUpdate: true,
    });
    expect(vi.mocked(setMangaConUpdatePolicy)).toHaveBeenCalledWith({
      mangaConDatabasePath: defaultLibraryPaths.databasePath,
      offlineMode: true,
      skipTankobonAutoUpdate: true,
    });
  });

  it("keeps the previous policy visible when the current shelf cannot save it", async () => {
    const user = userEvent.setup();
    const onUpdatePolicyChange = vi.fn();
    vi.mocked(setMangaConUpdatePolicy).mockRejectedValueOnce(new Error("数据库只读"));
    render(
      <SettingsView
        paths={defaultLibraryPaths}
        appVersion="4.2.1"
        updatePolicy={{ offlineMode: true, skipTankobonAutoUpdate: true }}
        onUpdatePolicyChange={onUpdatePolicyChange}
      />,
    );
    const checkbox = screen.getByLabelText("纯离线模式");
    await user.click(checkbox);
    expect(await screen.findByText(/保存追更策略失败.*数据库只读/)).toBeInTheDocument();
    expect(checkbox).toBeChecked();
    expect(checkbox).toBeEnabled();
    expect(onUpdatePolicyChange).not.toHaveBeenCalled();
  });

  it("picks a custom local update folder and passes searchPath to update check", async () => {
    const user = userEvent.setup();
    pickDirectoryMock.mockResolvedValue("D:\\Grisia Studio\\MangaShelf\\release");
    checkLocalInstallerUpdatesMock.mockResolvedValue({
      currentVersion: "4.0.0",
      hasUpdate: true,
      latest: {
        path: "D:\\Grisia Studio\\MangaShelf\\release\\MangaShelf_4.0.1_x64-setup.exe",
        fileName: "MangaShelf_4.0.1_x64-setup.exe",
        version: "4.0.1",
        isNewer: true,
      },
      packages: [
        {
          path: "D:\\Grisia Studio\\MangaShelf\\release\\MangaShelf_4.0.1_x64-setup.exe",
          fileName: "MangaShelf_4.0.1_x64-setup.exe",
          version: "4.0.1",
          isNewer: true,
        },
      ],
      searchedDirs: ["D:\\Grisia Studio\\MangaShelf\\release"],
    });

    render(
      <SettingsView paths={defaultLibraryPaths} appVersion="4.0.0" />,
    );

    await user.click(screen.getByRole("button", { name: "选择更新包目录" }));

    await waitFor(() => {
      expect(checkLocalInstallerUpdatesMock).toHaveBeenCalledWith({
        searchPath: "D:\\Grisia Studio\\MangaShelf\\release",
      });
    });
    expect(screen.getByTestId("update-latest-version")).toHaveTextContent(
      "v4.0.1",
    );
    window.localStorage.clear();
  });

  it("toggles autoPackCbz policy and runs bookshelf batch loose-chapter CBZ packing", async () => {
    const user = userEvent.setup();
    const onUpdatePolicyChange = vi.fn();
    const onLibraryMutated = vi.fn();
    const onNotify = vi.fn();
    packLooseChaptersToCbzMock.mockResolvedValue({
      packedComics: 3,
      packedChapters: 18,
      skippedActiveChapters: 1,
    });

    render(
      <SettingsView
        paths={{ ...defaultLibraryPaths, extraRoots: ["F:\\扩展书架"] }}
        appVersion="4.0.0"
        onUpdatePolicyChange={onUpdatePolicyChange}
        onLibraryMutated={onLibraryMutated}
        onNotify={onNotify}
      />,
    );

    const autoPackCheckbox = screen.getByLabelText("新下载章节自动无损封包为 .cbz");
    expect(autoPackCheckbox).not.toBeChecked();
    await user.click(autoPackCheckbox);
    expect(autoPackCheckbox).toBeChecked();
    expect(onUpdatePolicyChange).toHaveBeenCalledWith(
      expect.objectContaining({
        autoPackCbz: true,
      }),
    );
    expect(vi.mocked(setMangaConUpdatePolicy)).toHaveBeenLastCalledWith(
      expect.objectContaining({
        autoPackCbz: true,
      }),
    );

    await user.click(
      screen.getByRole("button", { name: "将书架散图章节批量打包为 .cbz" }),
    );
    await waitFor(() => {
      expect(packLooseChaptersToCbzMock).toHaveBeenCalledWith({
        bookshelfRoot: defaultLibraryPaths.bookshelfRoot,
        databasePath: defaultLibraryPaths.databasePath,
        extraRoots: ["F:\\扩展书架"],
      });
    });
    expect(screen.getByTestId("pack-cbz-status")).toHaveTextContent(
      "已将 3 部漫画的 18 个散图章节打包为 .cbz，跳过 1 个活跃下载章节",
    );
    expect(onLibraryMutated).toHaveBeenCalledTimes(1);
    expect(onNotify).toHaveBeenCalled();
  });

  it("exports portable JSON backup and restores backup with automatic library refresh", async () => {
    const user = userEvent.setup();
    const onLibraryMutated = vi.fn().mockResolvedValue(undefined);
    const onNotify = vi.fn();

    exportLibraryBackupMock
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce({
        filePath: "D:\\Backups\\mangashelf-2026.json",
        comicCount: 88,
        collectionCount: 4,
        bookmarkCount: 15,
      });
    importLibraryBackupMock.mockResolvedValueOnce({
      restoredComics: 88,
      restoredCollections: 4,
      restoredBookmarks: 15,
    });

    render(
      <SettingsView
        paths={defaultLibraryPaths}
        appVersion="4.0.0"
        onLibraryMutated={onLibraryMutated}
        onNotify={onNotify}
      />,
    );

    // Cancelled save dialog returns null -> stays silent
    await user.click(screen.getByRole("button", { name: "导出书库备份 (.json)" }));
    await waitFor(() => {
      expect(exportLibraryBackupMock).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByTestId("backup-status")).not.toBeInTheDocument();

    // Confirmed export
    await user.click(screen.getByRole("button", { name: "导出书库备份 (.json)" }));
    await waitFor(() => {
      expect(screen.getByTestId("backup-status")).toHaveTextContent(
        "已导出书库备份（88 部漫画 · 4 个书单 · 15 条书签）：D:\\Backups\\mangashelf-2026.json",
      );
    });

    // Import restore triggers library + collections refresh
    await user.click(screen.getByRole("button", { name: "导入恢复备份" }));
    await waitFor(() => {
      expect(importLibraryBackupMock).toHaveBeenCalledWith({
        databasePath: defaultLibraryPaths.databasePath,
      });
    });
    expect(screen.getByTestId("backup-status")).toHaveTextContent(
      "已恢复书库备份：88 部漫画 · 4 个书单 · 15 条书签",
    );
    expect(onLibraryMutated).toHaveBeenCalledTimes(1);
    expect(onNotify).toHaveBeenCalled();
  });

  it("configures LAN OPDS & Web reader service and copies LAN URLs", async () => {
    const user = userEvent.setup();
    const onNotify = vi.fn();
    configureLanServerMock.mockResolvedValue({
      running: true,
      port: 18888,
      pinEnabled: true,
      pin: "1234",
      allowProgressSync: true,
      urls: ["http://192.168.1.20:18888/"],
      opdsUrls: ["http://192.168.1.20:18888/opds"],
      lastError: null,
    });

    render(
      <SettingsView
        paths={{ ...defaultLibraryPaths, extraRoots: ["F:\\扩展书架"] }}
        appVersion="4.1.0"
        updatePolicy={{ offlineMode: true, skipTankobonAutoUpdate: true }}
        onNotify={onNotify}
      />,
    );

    expect(
      screen.getByText(/纯离线模式下仍可仅在本地局域网内按需启停本服务/),
    ).toBeInTheDocument();
    expect(screen.getByTestId("lan-server-status")).toHaveTextContent("未启动");

    const portInput = screen.getByLabelText("局域网服务端口");
    await user.clear(portInput);
    await user.type(portInput, "18888");
    const pinInput = screen.getByLabelText("局域网访问 PIN 码");
    await user.type(pinInput, "1234");

    await user.click(screen.getByLabelText("启用局域网 OPDS 与轻阅读服务"));

    await waitFor(() => {
      expect(configureLanServerMock).toHaveBeenCalledWith(
        {
          enabled: true,
          port: 18888,
          pin: "1234",
          allowProgressSync: true,
        },
        defaultLibraryPaths.bookshelfRoot,
        ["F:\\扩展书架"],
      );
    });
    expect(screen.getByTestId("lan-server-status")).toHaveTextContent(
      "运行中 · 端口 18888",
    );
    expect(screen.getByText("http://192.168.1.20:18888/")).toBeInTheDocument();
    expect(
      screen.getByText("http://192.168.1.20:18888/opds"),
    ).toBeInTheDocument();
  });

  it("runs WebP .cbz lossless slimming with live progress, RECYCLE_BIN_UNAVAILABLE confirm, and dedupTrashBytes cache display", async () => {
    const user = userEvent.setup();
    const onLibraryMutated = vi.fn().mockResolvedValue(undefined);
    const confirm = vi.fn().mockResolvedValue(true);
    let emitSlimProgress: ((p: WebpSlimProgress) => void) | undefined;
    listenWebpSlimProgressMock.mockImplementationOnce(async (cb) => {
      emitSlimProgress = cb;
      return () => undefined;
    });

    libraryCacheStatsMock.mockResolvedValue({
      bytes: 25 * 1024 * 1024,
      folders: 5,
      freedBytes: 0,
      extractBytes: 5 * 1024 * 1024,
      pageThumbsBytes: 2 * 1024 * 1024,
      remoteCoversBytes: 3 * 1024 * 1024,
      dedupTrashBytes: 15 * 1024 * 1024,
    });

    slimComicsToWebpCbzMock
      .mockRejectedValueOnce(new Error("RECYCLE_BIN_UNAVAILABLE: exFAT volume"))
      .mockImplementationOnce(async () => {
        emitSlimProgress?.({
          current: 2,
          total: 4,
          comicTitle: "测试漫画",
          chapterTitle: "第02话",
          savedBytes: 60 * 1024 * 1024,
        });
        return {
          convertedChapters: 4,
          skippedChapters: 1,
          failedChapters: 0,
          bytesBefore: 200 * 1024 * 1024,
          bytesAfter: 80 * 1024 * 1024,
          savedBytes: 120 * 1024 * 1024,
        };
      });

    render(
      <SettingsView
        paths={defaultLibraryPaths}
        mangaConDatabasePath={"D:\\MangaCon\\MangaCon.dat"}
        appVersion="4.1.0"
        confirm={confirm}
        onLibraryMutated={onLibraryMutated}
      />,
    );

    await user.click(screen.getByRole("button", { name: "查看缓存" }));
    await waitFor(() => {
      expect(screen.getByText(/去重回收 15\.0 MB/)).toBeInTheDocument();
    });

    await user.click(
      screen.getByRole("button", { name: "WebP .cbz 无损画质瘦身" }),
    );

    await waitFor(() => {
      expect(confirm).toHaveBeenCalledWith(
        expect.stringContaining("不支持 Windows 回收站"),
        expect.objectContaining({ danger: true }),
      );
    });
    expect(slimComicsToWebpCbzMock).toHaveBeenNthCalledWith(
      1,
      undefined,
      defaultLibraryPaths.bookshelfRoot,
      [],
      false,
      defaultLibraryPaths.databasePath,
      "D:\\MangaCon\\MangaCon.dat",
    );
    expect(slimComicsToWebpCbzMock).toHaveBeenNthCalledWith(
      2,
      undefined,
      defaultLibraryPaths.bookshelfRoot,
      [],
      true,
      defaultLibraryPaths.databasePath,
      "D:\\MangaCon\\MangaCon.dat",
    );
    await waitFor(() => {
      expect(screen.getByTestId("webp-slim-status")).toHaveTextContent(
        "已完成 4 话 WebP 无损瘦身，节省 120.0 MB",
      );
    });
    expect(onLibraryMutated).toHaveBeenCalledTimes(1);
  });

  it("refreshes library state when user cancels RECYCLE_BIN_UNAVAILABLE confirmation mid-batch during WebP slimming", async () => {
    const user = userEvent.setup();
    const onLibraryMutated = vi.fn().mockResolvedValue(undefined);
    const confirm = vi.fn().mockResolvedValueOnce(true).mockResolvedValue(false);

    slimComicsToWebpCbzMock.mockRejectedValueOnce(
      new Error("RECYCLE_BIN_UNAVAILABLE: NAS volume"),
    );

    render(
      <SettingsView
        paths={defaultLibraryPaths}
        appVersion="4.1.0"
        confirm={confirm}
        onLibraryMutated={onLibraryMutated}
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "WebP .cbz 无损画质瘦身" }),
    );

    await waitFor(() => {
      expect(confirm).toHaveBeenCalledTimes(2);
    });
    expect(slimComicsToWebpCbzMock).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(onLibraryMutated).toHaveBeenCalledTimes(1);
    });
    expect(screen.getByTestId("webp-slim-status")).toHaveTextContent(
      "已取消永久删除，已同步此前完成的瘦身结果",
    );
  });

  it("点击 WebP 无损画质瘦身后立即显示扫描进度条，并在收到扫描与转码事件后实时更新", async () => {
    const user = userEvent.setup();
    let emitProgress: ((p: { current: number; total: number; comicTitle: string; chapterTitle: string; savedBytes: number }) => void) | undefined;
    listenWebpSlimProgressMock.mockImplementationOnce(async (cb) => {
      emitProgress = cb;
      return () => undefined;
    });
    let resolveSlim: ((report: {
      convertedChapters: number;
      skippedChapters: number;
      failedChapters: number;
      bytesBefore: number;
      bytesAfter: number;
      savedBytes: number;
    }) => void) | undefined;
    slimComicsToWebpCbzMock.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveSlim = resolve;
        }),
    );

    render(
      <SettingsView
        paths={{
          bookshelfRoot: "E:\\书架",
          databasePath: "E:\\书架\\manga-library.sqlite",
        }}
        appVersion="4.1.3"
      />,
    );

    await user.click(
      screen.getByRole("button", { name: "WebP .cbz 无损画质瘦身" }),
    );

    // Immediately visible before any backend event arrives
    expect(screen.getByTestId("webp-slim-progress")).toHaveTextContent(
      "正在扫描书架中可无损瘦身的章节…",
    );

    // Scanning phase event (current === 0)
    await waitFor(() => expect(emitProgress).toBeDefined());
    emitProgress?.({
      current: 0,
      total: 10,
      comicTitle: "海贼王",
      chapterTitle: "正在扫描章节 (3/10)",
      savedBytes: 0,
    });
    await waitFor(() => {
      expect(screen.getByTestId("webp-slim-progress")).toHaveTextContent(
        "WebP 瘦身扫描：海贼王 · 正在扫描章节 (3/10)",
      );
    });

    // Conversion phase event (current > 0)
    emitProgress?.({
      current: 2,
      total: 4,
      comicTitle: "海贼王",
      chapterTitle: "第02话",
      savedBytes: 2 * 1024 * 1024,
    });
    await waitFor(() => {
      expect(screen.getByTestId("webp-slim-progress")).toHaveTextContent(
        "WebP 瘦身进度：2/4 · 海贼王 · 第02话（已省 2.0 MB）",
      );
    });

    resolveSlim?.({
      convertedChapters: 0,
      skippedChapters: 10,
      failedChapters: 0,
      bytesBefore: 0,
      bytesAfter: 0,
      savedBytes: 0,
    });
    await waitFor(() => {
      expect(screen.queryByTestId("webp-slim-progress")).not.toBeInTheDocument();
    });
  });

  it("toggles close-to-tray and optional Windows autostart preferences", async () => {
    const user = userEvent.setup();
    render(<SettingsView paths={defaultLibraryPaths} appVersion="4.2.0" />);

    const trayCheckbox = screen.getByLabelText("关闭主窗口时最小化到系统托盘常驻");
    const autostartCheckbox = screen.getByLabelText("开机自动启动 MangaShelf");
    const minimizedCheckbox = screen.getByLabelText("开机自启时静默最小化到托盘");

    await waitFor(() => {
      expect(trayCheckbox).toBeChecked();
      expect(autostartCheckbox).not.toBeChecked();
      expect(minimizedCheckbox).toBeDisabled();
    });

    await user.click(autostartCheckbox);
    await waitFor(() => {
      expect(setDesktopIntegrationPrefsMock).toHaveBeenCalledWith({
        closeToTray: true,
        autoStart: true,
        startMinimizedToTray: true,
      });
    });
    expect(minimizedCheckbox).not.toBeDisabled();
    expect(screen.getByTestId("desktop-prefs-message")).toHaveTextContent(
      "已开启开机自动启动",
    );

    await user.click(trayCheckbox);
    await waitFor(() => {
      expect(setDesktopIntegrationPrefsMock).toHaveBeenCalledWith({
        closeToTray: false,
        autoStart: true,
        startMinimizedToTray: true,
      });
    });
  });
});
