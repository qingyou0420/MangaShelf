import {
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  BarChart3,
  Compass,
  Library,
  LibraryBig,
  RefreshCw,
  Settings,
} from "lucide-react";
import "./App.css";
import "./styles/modals.css";
import type { UpdateCenterTab } from "./components/UpdateCenterModal";
import { LibraryView } from "./features/library/LibraryView";
import type { MetadataDraft } from "./features/library/MetadataDialog";

const SeriesView = lazy(() =>
  import("./features/library/SeriesView").then((m) => ({
    default: m.SeriesView,
  })),
);
const SettingsView = lazy(() =>
  import("./features/settings/SettingsView").then((m) => ({
    default: m.SettingsView,
  })),
);

const ReaderView = lazy(() =>
  import("./features/reader/ReaderView").then((m) => ({
    default: m.ReaderView,
  })),
);
const DiscoverView = lazy(() =>
  import("./features/discover/DiscoverView").then((m) => ({
    default: m.DiscoverView,
  })),
);
const UpdateCenterModal = lazy(() =>
  import("./components/UpdateCenterModal").then((m) => ({
    default: m.UpdateCenterModal,
  })),
);
const ReadingInsightsModal = lazy(() =>
  import("./features/insights/ReadingInsightsModal").then((m) => ({
    default: m.ReadingInsightsModal,
  })),
);
import { useAppUpdate } from "./hooks/useAppUpdate";
import { useConfirm } from "./hooks/useConfirm";
import { useLibrarySession } from "./hooks/useLibrarySession";
import { useMangaCon } from "./hooks/useMangaCon";
import { useToast } from "./hooks/useToast";
import {
  getMangaConUpdatePolicy,
  listCoverCandidates,
  listenWebpSlimProgress,
  openPath,
} from "./lib/api";
import { loadTheme, saveTheme, saveUpdatePolicyPrefs } from "./lib/defaults";
import { safeWindowScrollTo } from "./lib/scroll";
import type {
  LibraryComic,
  LocalChapter,
  MangaConUpdatePolicy,
  ReadingHistoryEntry,
  WebpSlimProgress,
} from "./lib/types";

type AppSection = "library" | "discover" | "settings";

const pendingPolicy: MangaConUpdatePolicy = {
  offlineMode: true,
  skipTankobonAutoUpdate: true,
};

const navigation: Array<{
  id: AppSection;
  label: string;
  icon: typeof Library;
}> = [
  { id: "library", label: "书库", icon: Library },
  { id: "discover", label: "发现", icon: Compass },
  { id: "settings", label: "设置", icon: Settings },
];

function formatStructuredFilter(prefix: "author" | "tag", raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "";
  }
  return /\s/.test(trimmed) ? `${prefix}:"${trimmed}"` : `${prefix}:${trimmed}`;
}

function App() {
  const [activeSection, setActiveSection] = useState<AppSection>("library");
  const [discoverInitialKeyword, setDiscoverInitialKeyword] = useState<
    string | undefined
  >(undefined);
  const [libraryExternalQuery, setLibraryExternalQuery] = useState<
    string | undefined
  >(undefined);
  const [insightsOpen, setInsightsOpen] = useState(false);
  const [isWebpSlimRunning, setIsWebpSlimRunning] = useState(false);
  const [webpSlimProgress, setWebpSlimProgress] =
    useState<WebpSlimProgress | null>(null);
  const [updateCenterTab, setUpdateCenterTab] =
    useState<UpdateCenterTab>("pending");
  const [theme, setTheme] = useState<"light" | "dark">(loadTheme);
  const { toastMessage, showToast } = useToast();
  const { confirm, dialog, isConfirmOpen } = useConfirm();
  const {
    paths,
    libraryReady,
    comics,
    collections,
    seriesComic,
    selectedComic,
    readerChapterId,
    seriesChapters,
    seriesChaptersMessage,
    statusMessage,
    isScanning,
    scanProgress,
    failedItems,
    bookshelfMissing,
    baselineCompleted,
    readerService,
    handleScanLibrary,
    handleFullScanLibrary,
    handleTargetedSync,
    handleCancelScan,
    handleToggleFavorite,
    handleSaveMetadata,
    handleMarkChaptersReadUpTo,
    handleOpenSeries,
    handleRescan,
    handlePackComicToCbz,
    handleSlimComicToWebp,
    handleReadComic,
    handleCloseReader,
    handleReaderPrefs,
    applyPaths,
    handleDeleteComic,
    handleDeleteMissingComics,
    handlePickBookshelf,
    handleClearProgress,
    handleDismissComicUpdate,
    handleDismissAllUpdates,
    handleCheckSingleComicUpdate,
    handleSetComicCover,
    handlePickExternalCover,
    handleSetComicCoverBytes,
    handleCreateCollection,
    handleRenameCollection,
    handleReorderCollections,
    handleDeleteCollection,
    handleUpdateCollectionComics,
    handleBatchUpdateComics,
    setSeriesComic,
    setStatusMessage,
    reloadLibrary,
    remoteProgress,
  } = useLibrarySession(showToast, confirm);

  const isReading = Boolean(selectedComic?.localPath);
  const [policyRetry, setPolicyRetry] = useState(0);
  const policyScope = useMemo(
    () => ({ databasePath: paths.databasePath, libraryReady, policyRetry }),
    [paths.databasePath, libraryReady, policyRetry],
  );
  const [policyResult, setPolicyResult] = useState<{
    scope: typeof policyScope;
    policy?: MangaConUpdatePolicy;
    error?: string;
  }>();
  const currentPolicy = policyResult?.scope === policyScope ? policyResult : undefined;
  const policyLoaded = Boolean(currentPolicy?.policy);
  const updatePolicy = currentPolicy?.policy ?? pendingPolicy;
  const {
    appVersion,
    availableAppUpdate,
    isOpeningAppInstaller,
    installAppUpdate,
  } = useAppUpdate(paths.databasePath, policyLoaded && !updatePolicy.offlineMode);

  useEffect(() => {
    if (!policyScope.libraryReady) return;
    let cancelled = false;
    void (async () => {
      try {
        const remote = await getMangaConUpdatePolicy({
          mangaConDatabasePath: policyScope.databasePath,
        });
        if (cancelled) return;
        if (typeof remote?.offlineMode !== "boolean") {
          throw new Error("未收到有效的离线设置");
        }
        setPolicyResult({ scope: policyScope, policy: saveUpdatePolicyPrefs(remote) });
      } catch (cause) {
        if (cancelled) return;
        const reason = cause instanceof Error ? cause.message : String(cause);
        const error = `读取追更策略失败，已暂停自动联网。${reason}`;
        setPolicyResult({ scope: policyScope, error });
        showToast(error);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [policyScope, showToast]);

  const handlePolicyChange = useCallback((policy: MangaConUpdatePolicy) => {
    setPolicyResult((prev) =>
      prev?.scope === policyScope ? { scope: policyScope, policy } : prev,
    );
  }, [policyScope]);
  const retryPolicyLoad = useCallback(() => setPolicyRetry((value) => value + 1), []);

  const mangaCon = useMangaCon({
    databasePath: paths.databasePath,
    libraryReady,
    offlineMode: updatePolicy.offlineMode,
    policyLoaded,
    pausedUiUpdates: isReading,
    showToast,
    onSyncLocations: handleTargetedSync,
    onLibraryChanged: reloadLibrary,
  });

  const hasBlockingModal = mangaCon.isOpen || insightsOpen || isConfirmOpen;

  const mangaConRef = useRef(mangaCon);
  mangaConRef.current = mangaCon;
  const comicsRef = useRef(comics);
  comicsRef.current = comics;

  useLayoutEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  const favoriteCount = useMemo(
    () => comics.filter((comic) => comic.favorited).length,
    [comics],
  );
  const libraryScrollYRef = useRef<number>(0);
  const wasInSubViewRef = useRef<boolean>(false);

  useEffect(() => {
    const inSubView = isReading || Boolean(seriesComic);
    if (inSubView && !wasInSubViewRef.current) {
      wasInSubViewRef.current = true;
      safeWindowScrollTo(0, 0);
    } else if (!inSubView && wasInSubViewRef.current && activeSection === "library") {
      wasInSubViewRef.current = false;
      const savedY = libraryScrollYRef.current;
      window.requestAnimationFrame(() => {
        safeWindowScrollTo(0, savedY);
      });
    }
  }, [isReading, seriesComic, activeSection]);

  const checkProg = mangaCon.overview?.updateCheckProgress ?? null;
  const isDownloaderRunning = Boolean(mangaCon.overview?.isProcessRunning);
  const pausedSourceCount =
    mangaCon.overview?.taskStatus.pausedSources?.length ?? 0;
  const activeTaskCount = mangaCon.overview?.taskStatus.activeTasks ?? 0;
  const pendingUpdateCount = mangaCon.overview?.pendingUpdates.length ?? 0;
  const isUpdateRunning = Boolean(isDownloaderRunning || checkProg);
  const preferNativeWebp = mangaCon.overview
    ? !mangaCon.overview.webpToPng
    : true;
  const activeTaskItem =
    mangaCon.overview?.taskStatus.recentTasks.find((t) => t.status === "active") ??
    null;

  const sidebarTaskSummary = useMemo(() => {
    if (checkProg) {
      const pct =
        checkProg.totalCount > 0
          ? Math.min(
              100,
              Math.round((checkProg.checkedCount / checkProg.totalCount) * 100),
            )
          : 0;
      return {
        tab: "pending" as UpdateCenterTab,
        title: `远端检测中 (${checkProg.checkedCount}/${checkProg.totalCount})`,
        subtitle: checkProg.currentMangaName || "拉取目录索引…",
        progressPct: pct,
        spinning: true,
      };
    }
    if (activeTaskCount > 0) {
      if (!isDownloaderRunning) {
        return {
          tab: "tasks" as UpdateCenterTab,
          title:
            pausedSourceCount > 0
              ? `队列已暂缓 · 剩余 ${activeTaskCount} 话`
              : `队列待继续 · 剩余 ${activeTaskCount} 话`,
          subtitle:
            pausedSourceCount > 0
              ? "受阻图源已自动暂缓，点击查看详情"
              : "点击打开更新中心继续下载",
          progressPct: null,
          spinning: false,
        };
      }
      const donePages = activeTaskItem?.downloadedPages ?? 0;
      const totalPages = activeTaskItem?.totalPages ?? 0;
      const pct =
        totalPages > 0
          ? Math.min(100, Math.round((donePages / totalPages) * 100))
          : null;
      return {
        tab: "tasks" as UpdateCenterTab,
        title: `后台下载中 · 剩余 ${activeTaskCount} 话`,
        subtitle: activeTaskItem
          ? `${activeTaskItem.mangaLocation} · ${activeTaskItem.chapterTitle}${
              totalPages > 0 ? ` (${donePages}/${totalPages})` : ""
            }`
          : "正在解析章节图片…",
        progressPct: pct,
        spinning: true,
      };
    }
    if (pendingUpdateCount > 0) {
      return {
        tab: "pending" as UpdateCenterTab,
        title: `发现 ${pendingUpdateCount} 话新章节待更`,
        subtitle: "点击打开更新中心一键下载",
        progressPct: null,
        spinning: false,
      };
    }
    return null;
  }, [
    checkProg,
    activeTaskCount,
    isDownloaderRunning,
    pausedSourceCount,
    activeTaskItem,
    pendingUpdateCount,
  ]);

  // Stabilized callbacks so high-frequency background download progress never breaks child React.memo
  const handleReaderBack = useCallback(() => {
    handleCloseReader();
    setActiveSection("library");
  }, [handleCloseReader]);

  const handleReaderComicChange = useCallback(
    (comic: LibraryComic) => {
      void handleReaderPrefs(comic);
    },
    [handleReaderPrefs],
  );

  const handleToggleFavoriteCallback = useCallback(
    (comic: LibraryComic) => {
      void handleToggleFavorite(comic);
    },
    [handleToggleFavorite],
  );

  const handleSaveMetadataCallback = useCallback(
    (comic: LibraryComic, draft: MetadataDraft) => {
      void handleSaveMetadata(comic, draft);
    },
    [handleSaveMetadata],
  );

  const handleSeriesBack = useCallback(() => {
    setSeriesComic(undefined);
  }, [setSeriesComic]);

  const handleSeriesRead = useCallback(
    (comic: LibraryComic, chapter?: LocalChapter) => {
      handleReadComic(comic, "series", chapter);
    },
    [handleReadComic],
  );

  const handleMarkReadUpToCallback = useCallback(
    (comic: LibraryComic, chapter: LocalChapter) => {
      void handleMarkChaptersReadUpTo(comic, chapter);
    },
    [handleMarkChaptersReadUpTo],
  );

  const handleOpenFolderCallback = useCallback(
    (path: string) => {
      void openPath(path).catch((cause) => {
        showToast(cause instanceof Error ? cause.message : String(cause));
      });
    },
    [showToast],
  );

  const handleCheckSingleUpdateCallback = useCallback(
    (comic: LibraryComic) =>
      handleCheckSingleComicUpdate(comic, () => {
        void mangaConRef.current.refreshOverview(false);
      }),
    [handleCheckSingleComicUpdate],
  );

  const handleDismissComicUpdateCallback = useCallback(
    (comic: LibraryComic) => {
      void handleDismissComicUpdate(comic);
    },
    [handleDismissComicUpdate],
  );

  const handleDismissAllUpdatesCallback = useCallback(() => {
    void handleDismissAllUpdates();
  }, [handleDismissAllUpdates]);

  const handleListCoversCallback = useCallback(
    (comic: LibraryComic) => listCoverCandidates(comic.localPath ?? ""),
    [],
  );

  const handleClearProgressCallback = useCallback(
    (comic: LibraryComic) => {
      void handleClearProgress(comic);
    },
    [handleClearProgress],
  );

  const handleDeleteComicCallback = useCallback(
    (comic: LibraryComic) => {
      void handleDeleteComic(comic, () => {
        void mangaConRef.current.refreshOverview(false);
      });
    },
    [handleDeleteComic],
  );

  const handleSetCoverCallback = useCallback(
    (comic: LibraryComic, sourcePath: string) => {
      void handleSetComicCover(comic, sourcePath);
    },
    [handleSetComicCover],
  );

  useEffect(() => {
    if (typeof listenWebpSlimProgress !== "function") {
      return;
    }
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void Promise.resolve(
      listenWebpSlimProgress((progress) => {
        if (!cancelled) {
          setWebpSlimProgress(progress);
        }
      }),
    )
      .then((fn) => {
        if (cancelled) {
          fn?.();
          return;
        }
        unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const handleWebpSlimRunningChange = useCallback((running: boolean) => {
    setIsWebpSlimRunning(running);
    if (!running) {
      setWebpSlimProgress(null);
    }
  }, []);

  const handleSlimComicToWebpCallback = useCallback(
    async (comic: LibraryComic) => {
      setIsWebpSlimRunning(true);
      setWebpSlimProgress(null);
      try {
        await handleSlimComicToWebp(
          comic,
          mangaConRef.current.overview?.databasePath || undefined,
        );
      } finally {
        setIsWebpSlimRunning(false);
        setWebpSlimProgress(null);
      }
    },
    [handleSlimComicToWebp],
  );

  const handleDiscoverAuthorAction = useCallback(
    (author: string) => {
      const firstAuthor =
        author
          .split(/[/,，;；]/)
          .map((s) => s.trim())
          .find(Boolean) ?? author.trim();
      if (!firstAuthor) {
        return;
      }
      setDiscoverInitialKeyword(firstAuthor);
      setSeriesComic(undefined);
      setActiveSection("discover");
    },
    [setSeriesComic],
  );

  const handleDiscoverAuthorCallback = updatePolicy.offlineMode
    ? undefined
    : handleDiscoverAuthorAction;

  const handleLibraryOpenSeries = useCallback(
    (comic: LibraryComic) => {
      libraryScrollYRef.current = window.scrollY || 0;
      handleOpenSeries(comic);
      setActiveSection("library");
    },
    [handleOpenSeries],
  );

  const handleLibraryReadComic = useCallback(
    (comic: LibraryComic) => {
      libraryScrollYRef.current = window.scrollY || 0;
      handleReadComic(comic, "library");
    },
    [handleReadComic],
  );

  const handleLibraryScan = useCallback(() => {
    void handleScanLibrary();
  }, [handleScanLibrary]);

  const handleLibraryCancelScan = useCallback(() => {
    void handleCancelScan();
  }, [handleCancelScan]);

  const handleOpenUrlImport = useCallback(() => {
    setUpdateCenterTab("import");
    mangaConRef.current.setIsOpen(true);
  }, []);

  const handleOpenDedupBind = useCallback(() => {
    setUpdateCenterTab("dedup-bind");
    mangaConRef.current.setIsOpen(true);
  }, []);

  const handleOpenUpdateCenter = useCallback(() => {
    setUpdateCenterTab("pending");
    mangaConRef.current.setIsOpen(true);
  }, []);

  const handlePickBookshelfCallback = useCallback(() => {
    void handlePickBookshelf();
  }, [handlePickBookshelf]);

  const handleDeleteMissingCallback = useCallback(() => {
    void handleDeleteMissingComics();
  }, [handleDeleteMissingComics]);

  const handleRedownloadMissingCallback = useCallback((remoteUri: string) => {
    setUpdateCenterTab("import");
    mangaConRef.current.openImportWithUri(remoteUri);
  }, []);

  const handleCreateCollectionCallback = useCallback(
    (name: string) => {
      void handleCreateCollection(name);
    },
    [handleCreateCollection],
  );

  const handleRenameCollectionCallback = useCallback(
    (collectionId: string, name: string) => {
      void handleRenameCollection(collectionId, name);
    },
    [handleRenameCollection],
  );

  const handleReorderCollectionsCallback = useCallback(
    (collectionIds: string[]) => {
      void handleReorderCollections(collectionIds);
    },
    [handleReorderCollections],
  );

  const handleDeleteCollectionCallback = useCallback(
    (id: string) => {
      void handleDeleteCollection(id);
    },
    [handleDeleteCollection],
  );

  const handleUpdateCollectionComicsCallback = useCallback(
    (colId: string, ids: string[], add: boolean) => {
      void handleUpdateCollectionComics(colId, ids, add);
    },
    [handleUpdateCollectionComics],
  );

  const handleBatchUpdateComicsCallback = useCallback(
    (params: {
      comicIds: string[];
      favorited?: boolean;
      addTags?: string[];
      seriesStatus?: string;
    }) => {
      void handleBatchUpdateComics(params);
    },
    [handleBatchUpdateComics],
  );

  const handleConsumeExternalQuery = useCallback(() => {
    setLibraryExternalQuery(undefined);
  }, []);

  const handleConsumeDiscoverKeyword = useCallback(() => {
    setDiscoverInitialKeyword(undefined);
  }, []);

  const handleDiscoverImportSuccess = useCallback(async () => {
    await reloadLibrary();
    await mangaConRef.current.refreshOverview(false);
  }, [reloadLibrary]);

  const handleDiscoverManualImport = useCallback((uriOrUrl: string) => {
    setUpdateCenterTab("import");
    mangaConRef.current.openImportWithUri(uriOrUrl);
  }, []);

  const handleDiscoverOpenExisting = useCallback(
    (comicId?: string | null, location?: string | null, uri?: string | null) => {
      const matched = comicsRef.current.find(
        (c) =>
          (comicId && c.id === comicId) ||
          (uri && (c.sourceUri === uri || c.id === uri)) ||
          (location && (c.location === location || c.name === location)),
      );
      if (matched && matched.localPath) {
        handleOpenSeries(matched);
        setActiveSection("library");
      } else {
        setUpdateCenterTab("tasks");
        mangaConRef.current.setIsOpen(true);
      }
    },
    [handleOpenSeries],
  );

  const handleOpenSettings = useCallback(() => {
    setActiveSection("settings");
  }, []);

  const handleThemeChange = useCallback((next: "light" | "dark") => {
    const saved = saveTheme(next);
    document.documentElement.dataset.theme = saved;
    setTheme(saved);
  }, []);

  const handleCloseInsights = useCallback(() => {
    setInsightsOpen(false);
  }, []);

  const handleContinueFromInsights = useCallback(
    (entry: ReadingHistoryEntry) => {
      const matched = comicsRef.current.find((c) => c.id === entry.comicId);
      if (matched && matched.localPath) {
        setInsightsOpen(false);
        libraryScrollYRef.current = window.scrollY || 0;
        handleReadComic(matched, "library", entry.chapterId);
        setActiveSection("library");
      } else {
        showToast(
          `《${entry.comicName}》当前本地文件夹不可用，请检查书架目录或重新扫描`,
        );
      }
    },
    [handleReadComic, showToast],
  );

  const handleInsightsFilterAuthor = useCallback(
    (author: string) => {
      setInsightsOpen(false);
      setSeriesComic(undefined);
      setActiveSection("library");
      setLibraryExternalQuery(formatStructuredFilter("author", author));
    },
    [setSeriesComic],
  );

  const handleInsightsFilterTag = useCallback(
    (tag: string) => {
      setInsightsOpen(false);
      setSeriesComic(undefined);
      setActiveSection("library");
      setLibraryExternalQuery(formatStructuredFilter("tag", tag));
    },
    [setSeriesComic],
  );

  async function handleInstallAppUpdate() {
    try {
      const message = await installAppUpdate();
      if (!message || !availableAppUpdate) {
        return;
      }
      showToast(message);
      setStatusMessage(
        `正在安装 v${availableAppUpdate.version}（${availableAppUpdate.fileName}）`,
      );
    } catch (cause) {
      const message =
        cause instanceof Error ? cause.message : String(cause ?? "无法打开安装包");
      showToast(message);
      setStatusMessage(message);
    }
  }

  return (
    <main
      className={[
        isReading ? "app-shell reading-mode" : "app-shell",
        theme === "dark" ? "theme-dark" : "theme-light",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      {toastMessage && (
        <div className="app-toast" role="status" aria-live="polite">
          {toastMessage}
        </div>
      )}
      {mangaCon.isOpen && (
        <Suspense fallback={null}>
          <UpdateCenterModal
            isOpen={mangaCon.isOpen}
            initialTab={updateCenterTab}
            initialImportUrl={mangaCon.pendingImportUrl}
            bookshelfRoot={paths.bookshelfRoot}
            databasePath={paths.databasePath}
            overview={mangaCon.overview}
            isLoading={mangaCon.isCheckingGaps}
            isWorking={mangaCon.isBusy}
            autoCloseProcess={mangaCon.autoCloseProcess}
            isScanningLibrary={isScanning}
            isParsingUrl={mangaCon.isParsingUrl}
            parsedManga={mangaCon.parsedManga}
            parseError={mangaCon.parseError}
            showToast={showToast}
            confirm={confirm}
            onSyncLocations={handleTargetedSync}
            onClose={() => mangaCon.setIsOpen(false)}
            onRefresh={(includeLocalGaps) =>
              void mangaCon.refreshOverview(Boolean(includeLocalGaps))
            }
            onToggleAutoClose={mangaCon.toggleAutoClose}
            onToggleWebpOriginal={(saveWebpDirectly) =>
              void mangaCon.handleToggleWebpOriginal(saveWebpDirectly)
            }
            onQueueUpdates={(params) => void mangaCon.handleQueueUpdates(params)}
            onRepairFailed={() => void mangaCon.handleRepairFailed()}
            onResumeUnfinished={() => void mangaCon.handleResumeUnfinished()}
            onClearFinished={() => void mangaCon.handleClearFinished()}
            onLaunchRemoteCheck={() => void mangaCon.handleLaunchRemoteCheck()}
            onStopProcess={() => void mangaCon.handleStopProcess()}
            onSyncUpdated={() =>
              void handleTargetedSync(
                mangaCon.overview?.taskStatus.affectedLocations ?? [],
              )
            }
            onFullScanLibrary={() => void handleFullScanLibrary()}
            onOpenMangaByLocation={(mangaLocation, uri) => {
              const matched = comics.find(
                (c) =>
                  (uri && (c.sourceUri === uri || c.id === uri)) ||
                  c.location === mangaLocation ||
                  c.name === mangaLocation,
              );
              if (matched && matched.localPath) {
                mangaCon.setIsOpen(false);
                handleOpenSeries(matched);
                setActiveSection("library");
              } else {
                showToast(
                  "该漫画尚未同步到本地书架，可等待下载完成或点击「按需同步书架」",
                );
              }
            }}
            onPrioritizeManga={(uri, mangaLocation) =>
              void mangaCon.handlePrioritizeManga(uri, mangaLocation)
            }
            onCancelTask={(taskId, label) =>
              void mangaCon.handleCancelTask(taskId, label)
            }
            onCancelMangaTasks={(uri, mangaLocation) =>
              void mangaCon.handleCancelMangaTasks(uri, mangaLocation)
            }
            onParseUrl={mangaCon.handleParseUrl}
            onClearParsedManga={mangaCon.handleClearParsedManga}
            onImportParsedManga={mangaCon.handleImportParsedManga}
          />
        </Suspense>
      )}
      {insightsOpen && (
        <Suspense fallback={null}>
          <ReadingInsightsModal
            isOpen={insightsOpen}
            databasePath={paths.databasePath}
            onClose={handleCloseInsights}
            onContinueReading={handleContinueFromInsights}
            onFilterAuthor={handleInsightsFilterAuthor}
            onFilterTag={handleInsightsFilterTag}
          />
        </Suspense>
      )}
      {dialog}
      {!isReading && (
        <aside
          className="sidebar"
          aria-label="主导航"
          inert={hasBlockingModal || undefined}
        >
          <div className="brand-block">
            <div className="brand-icon">
              <LibraryBig size={20} aria-hidden="true" />
            </div>
            <div className="brand-text">
              <strong>MangaShelf</strong>
              <span className="brand-sub">漫画书架</span>
              <div className="brand-version-row">
                {appVersion && (
                  <span
                    className="brand-version"
                    data-testid="sidebar-app-version"
                  >
                    v{appVersion}
                  </span>
                )}
                {availableAppUpdate && (
                  <button
                    type="button"
                    className="sidebar-update-btn"
                    data-testid="sidebar-app-update"
                    disabled={isOpeningAppInstaller}
                    title={`发现云端版本 v${availableAppUpdate.version}，点击下载安装`}
                    onClick={() => void handleInstallAppUpdate()}
                  >
                    {isOpeningAppInstaller
                      ? "…"
                      : `更新 v${availableAppUpdate.version}`}
                  </button>
                )}
              </div>
            </div>
          </div>

          <nav className="nav-list">
            {navigation.map(({ id, label, icon: Icon }) => (
              <button
                className={
                  activeSection === id && !seriesComic ? "nav-item active" : "nav-item"
                }
                type="button"
                key={id}
                onClick={() => {
                  setSeriesComic(undefined);
                  setActiveSection(id);
                }}
              >
                <Icon size={17} aria-hidden="true" />
                <span>{label}</span>
              </button>
            ))}
            <button
              className={insightsOpen ? "nav-item active" : "nav-item"}
              type="button"
              aria-haspopup="dialog"
              onClick={() => setInsightsOpen(true)}
            >
              <BarChart3 size={17} aria-hidden="true" />
              <span>阅读统计</span>
            </button>
          </nav>

          {sidebarTaskSummary && (
            <button
              type="button"
              className="sidebar-task-widget"
              onClick={() => {
                setUpdateCenterTab(sidebarTaskSummary.tab);
                mangaCon.setIsOpen(true);
              }}
            >
              <div className="sidebar-task-head">
                <RefreshCw
                  size={13}
                  className={sidebarTaskSummary.spinning ? "spin-icon" : ""}
                  aria-hidden="true"
                />
                <strong>{sidebarTaskSummary.title}</strong>
              </div>
              <span className="sidebar-task-sub muted">
                {sidebarTaskSummary.subtitle}
              </span>
              {sidebarTaskSummary.progressPct !== null && (
                <div className="sidebar-task-bar">
                  <div
                    className="sidebar-task-bar-fill"
                    style={{ width: `${sidebarTaskSummary.progressPct}%` }}
                  />
                </div>
              )}
            </button>
          )}

          {(isWebpSlimRunning || webpSlimProgress) && (
            <button
              type="button"
              className="sidebar-task-widget"
              data-testid="sidebar-webp-slim-widget"
              onClick={() => {
                setSeriesComic(undefined);
                setActiveSection("settings");
              }}
            >
              <div className="sidebar-task-head">
                <RefreshCw size={13} className="spin-icon" aria-hidden="true" />
                <strong>
                  {webpSlimProgress && webpSlimProgress.current > 0
                    ? `WebP 瘦身 ${webpSlimProgress.current}/${webpSlimProgress.total}`
                    : "WebP 无损瘦身扫描中"}
                </strong>
              </div>
              <span className="sidebar-task-sub muted">
                {webpSlimProgress
                  ? `${webpSlimProgress.comicTitle} · ${webpSlimProgress.chapterTitle}`
                  : "正在扫描可瘦身章节…"}
              </span>
              <div className="sidebar-task-bar">
                {(() => {
                  let pct: number | null = null;
                  if (
                    webpSlimProgress &&
                    webpSlimProgress.current > 0 &&
                    webpSlimProgress.total > 0
                  ) {
                    pct = Math.min(
                      100,
                      Math.round(
                        (webpSlimProgress.current / webpSlimProgress.total) * 100,
                      ),
                    );
                  } else if (webpSlimProgress && webpSlimProgress.current === 0) {
                    const match = webpSlimProgress.chapterTitle.match(
                      /\((\d+)\/(\d+)\)/,
                    );
                    if (match) {
                      const cur = Number.parseInt(match[1], 10);
                      const tot = Number.parseInt(match[2], 10);
                      if (tot > 0) {
                        pct = Math.min(100, Math.round((cur / tot) * 100));
                      }
                    }
                  }
                  return (
                    <div
                      className={
                        pct === null
                          ? "sidebar-task-bar-fill is-indeterminate"
                          : "sidebar-task-bar-fill"
                      }
                      style={pct === null ? undefined : { width: `${pct}%` }}
                    />
                  );
                })()}
              </div>
            </button>
          )}

          <div className="sidebar-stats" aria-label="摘要">
            <div>
              <span>书库</span>
              <strong>{comics.length}</strong>
            </div>
            <div>
              <span>收藏</span>
              <strong>{favoriteCount}</strong>
            </div>
          </div>

          <div className="sidebar-footer" role="status" aria-live="polite">
            {statusMessage}
          </div>
        </aside>
      )}

      <section
        className={isReading ? "content-shell reader-shell-host" : "content-shell"}
        inert={hasBlockingModal || undefined}
      >
        {isReading ? (
          <Suspense
            fallback={
              <div
                className="view-lazy-fallback reader-fallback"
                role="status"
                aria-live="polite"
              >
                正在打开阅读器…
              </div>
            }
          >
            <ReaderView
              remoteProgress={remoteProgress}
              comic={selectedComic}
              initialChapterId={readerChapterId}
              onBack={handleReaderBack}
              onComicChange={handleReaderComicChange}
              onToggleFavorite={handleToggleFavoriteCallback}
              service={readerService}
            />
          </Suspense>
        ) : seriesComic && activeSection === "library" ? (
          <Suspense
            fallback={
              <div
                className="view-lazy-fallback"
                role="status"
                aria-live="polite"
              >
                正在加载详情页…
              </div>
            }
          >
            <SeriesView
              comic={seriesComic}
              chapters={seriesChapters}
              chaptersMessage={seriesChaptersMessage}
              onBack={handleSeriesBack}
              onRead={handleSeriesRead}
              onToggleFavorite={handleToggleFavoriteCallback}
              onSaveMetadata={handleSaveMetadataCallback}
              onMarkReadUpTo={handleMarkReadUpToCallback}
              onOpenFolder={handleOpenFolderCallback}
              onRescan={handleRescan}
              onPackLooseChapters={handlePackComicToCbz}
              onSlimToWebp={handleSlimComicToWebpCallback}
              onCheckSingleUpdate={handleCheckSingleUpdateCallback}
              onDismissComicUpdate={handleDismissComicUpdateCallback}
              onListCovers={handleListCoversCallback}
              onClearProgress={handleClearProgressCallback}
              onDeleteComic={handleDeleteComicCallback}
              onSetCover={handleSetCoverCallback}
              onPickExternalCover={handlePickExternalCover}
              onSetCoverBytes={handleSetComicCoverBytes}
              onDiscoverAuthor={handleDiscoverAuthorCallback}
            />
          </Suspense>
        ) : (
          <>
            {activeSection === "discover" && (
              <Suspense
                fallback={
                  <div
                    className="view-lazy-fallback"
                    role="status"
                    aria-live="polite"
                  >
                    正在加载发现页…
                  </div>
                }
              >
                <DiscoverView
                  bookshelfRoot={paths.bookshelfRoot}
                  databasePath={paths.databasePath}
                  collections={collections}
                  offlineMode={updatePolicy.offlineMode}
                  initialKeyword={discoverInitialKeyword}
                  preferNativeWebp={preferNativeWebp}
                  showToast={showToast}
                  confirm={confirm}
                  onConsumeInitialKeyword={handleConsumeDiscoverKeyword}
                  onImportSuccess={handleDiscoverImportSuccess}
                  onOpenManualImport={handleDiscoverManualImport}
                  onOpenExistingComic={handleDiscoverOpenExisting}
                  onOpenSettings={handleOpenSettings}
                />
              </Suspense>
            )}
            {activeSection === "library" && (
              <LibraryView
                comics={comics}
                collections={collections}
                onCreateCollection={handleCreateCollectionCallback}
                onRenameCollection={handleRenameCollectionCallback}
                onReorderCollections={handleReorderCollectionsCallback}
                onDeleteCollection={handleDeleteCollectionCallback}
                onUpdateCollectionComics={handleUpdateCollectionComicsCallback}
                onBatchUpdateComics={handleBatchUpdateComicsCallback}
                initialScrollY={libraryScrollYRef.current}
                onOpenSeries={handleLibraryOpenSeries}
                onReadComic={handleLibraryReadComic}
                onScanLibrary={handleLibraryScan}
                onCancelScan={handleLibraryCancelScan}
                onOpenUrlImport={handleOpenUrlImport}
                onOpenDedupBind={handleOpenDedupBind}
                onOpenUpdateCenter={handleOpenUpdateCenter}
                pendingUpdateCount={pendingUpdateCount}
                activeUpdateTasks={activeTaskCount}
                isUpdateRunning={isUpdateRunning}
                onToggleFavorite={handleToggleFavoriteCallback}
                onSaveMetadata={handleSaveMetadataCallback}
                onPickExternalCover={handlePickExternalCover}
                onSetCoverBytes={handleSetComicCoverBytes}
                onPickBookshelf={handlePickBookshelfCallback}
                onDeleteComic={handleDeleteComicCallback}
                onDeleteMissingComics={handleDeleteMissingCallback}
                onRedownloadMissingComic={handleRedownloadMissingCallback}
                onDismissComicUpdate={handleDismissComicUpdateCallback}
                onDismissAllUpdates={handleDismissAllUpdatesCallback}
                isScanning={isScanning}
                scanProgress={scanProgress}
                failedItems={failedItems}
                bookshelfMissing={bookshelfMissing}
                baselineCompleted={baselineCompleted}
                externalQuery={libraryExternalQuery}
                onConsumeExternalQuery={handleConsumeExternalQuery}
              />
            )}
            {activeSection === "settings" && (
              <Suspense
                fallback={
                  <div
                    className="view-lazy-fallback"
                    role="status"
                    aria-live="polite"
                  >
                    正在加载设置页…
                  </div>
                }
              >
                <SettingsView
                  paths={paths}
                  mangaConDatabasePath={
                    mangaCon.overview?.databasePath || undefined
                  }
                  onSavePaths={applyPaths}
                  onNotify={showToast}
                  confirm={confirm}
                  appVersion={appVersion}
                  theme={theme}
                  onThemeChange={handleThemeChange}
                  updatePolicy={updatePolicy}
                  policyLoaded={policyLoaded}
                  policyLoadError={currentPolicy?.error}
                  onRetryPolicyLoad={retryPolicyLoad}
                  onUpdatePolicyChange={handlePolicyChange}
                  onLibraryMutated={reloadLibrary}
                  externalWebpSlimProgress={webpSlimProgress}
                  isExternalWebpSlimming={isWebpSlimRunning}
                  onWebpSlimRunningChange={handleWebpSlimRunningChange}
                />
              </Suspense>
            )}
          </>
        )}
      </section>
    </main>
  );
}

export default App;
