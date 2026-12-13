import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  cancelMangaConTasks,
  clearMangaConFinishedTasks,
  getMangaConOverview,
  importMangaConUrl,
  launchMangaConApp,
  listenMangaConWorkerEvent,
  parseMangaConUrl,
  prioritizeMangaConManga,
  queueMangaConUpdates,
  repairMangaConFailedTasks,
  resumeMangaConUnfinishedTasks,
  setMangaConWebpToPng,
  stopMangaConApp,
} from "../lib/api";
import type { MangaConOverview, ParsedMangaUrlResult } from "../lib/types";

const AUTO_CLOSE_STORAGE_KEY = "manga-library.mangacon-auto-close";
export const AUTO_UPDATE_CHECK_INTERVAL_MS = 60 * 60 * 1000;
const AUTO_SYNC_DEBOUNCE_MS = 12_000;

function databaseKey(path: string) {
  return path.replaceAll("\\", "/").toLowerCase()
    .replace(/^\/\/\?\/unc\//, "//").replace(/^\/\/\?\//, "").replace(/\/+$/, "");
}

function loadAutoClosePref(): boolean {
  try {
    const raw = window.localStorage.getItem(AUTO_CLOSE_STORAGE_KEY);
    return raw === null ? true : raw === "1";
  } catch {
    return true;
  }
}

export function useMangaCon(options: {
  databasePath: string;
  libraryReady?: boolean;
  offlineMode?: boolean;
  policyLoaded?: boolean;
  pausedUiUpdates?: boolean;
  showToast: (message: string) => void;
  onSyncLocations: (locations: string[], quiet?: boolean) => Promise<void>;
  onLibraryChanged?: () => Promise<void> | void;
}) {
  const {
    databasePath,
    libraryReady = true,
    offlineMode = false,
    policyLoaded = true,
    pausedUiUpdates = false,
    showToast,
    onSyncLocations,
    onLibraryChanged,
  } = options;
  const [overview, setOverview] = useState<MangaConOverview | null>(null);
  const [isOpen, setIsOpen] = useState(false);
  const [isBusy, setIsBusy] = useState(false);
  const [isCheckingGaps, setIsCheckingGaps] = useState(false);
  const [isMonitoringRemote, setIsMonitoringRemote] = useState(false);
  const [autoCloseProcess, setAutoCloseProcess] = useState<boolean>(loadAutoClosePref);
  const [isParsingUrl, setIsParsingUrl] = useState(false);
  const [parsedManga, setParsedManga] = useState<ParsedMangaUrlResult | null>(null);
  const [parseError, setParseError] = useState<string | null>(null);
  const [pendingImportUrl, setPendingImportUrl] = useState<string>("");
  const prevActiveTasksRef = useRef<number>(0);
  const prevFinishedTasksRef = useRef<number | null>(null);
  const wasProcessRunningRef = useRef<boolean>(false);
  const pollInFlightRef = useRef<boolean>(false);
  const autoSyncTimerRef = useRef<number | undefined>(undefined);
  const hasStartedInitialAutoCheckRef = useRef<boolean>(false);
  const isLaunchingRemoteRef = useRef<boolean>(false);
  const pendingOverviewRefreshRef = useRef<boolean>(false);
  const pendingFinishedSyncRef = useRef<boolean>(false);
  const trackedLocationsRef = useRef<Set<string>>(new Set());
  // Identity, not just a path match, distinguishes A → B → A with A still in flight.
  const session = useMemo(() => Symbol(databasePath), [databasePath, libraryReady]);
  const activeSession = useRef<symbol | null>(session);
  const isCurrent = useCallback(() => activeSession.current === session, [session]);
  const overviewRequest = useRef(0);
  const workerEpoch = useRef(0);
  const onSyncLocationsRef = useRef(onSyncLocations);
  onSyncLocationsRef.current = onSyncLocations;
  const showToastRef = useRef(showToast);
  showToastRef.current = showToast;

  const flushTrackedLocations = useCallback((quiet: boolean) => {
    if (autoSyncTimerRef.current !== undefined) {
      window.clearTimeout(autoSyncTimerRef.current);
      autoSyncTimerRef.current = undefined;
    }
    if (trackedLocationsRef.current.size === 0) {
      return;
    }
    const locations = Array.from(trackedLocationsRef.current);
    trackedLocationsRef.current.clear();
    void onSyncLocationsRef.current(locations, quiet);
  }, []);

  useEffect(() => {
    activeSession.current = session;
    workerEpoch.current = 0;
    setOverview(null);
    setIsBusy(false);
    setIsCheckingGaps(false);
    setIsMonitoringRemote(false);
    setIsParsingUrl(false);
    setParsedManga(null);
    setParseError(null);
    setPendingImportUrl("");
    prevActiveTasksRef.current = 0;
    prevFinishedTasksRef.current = null;
    wasProcessRunningRef.current = false;
    pollInFlightRef.current = false;
    hasStartedInitialAutoCheckRef.current = false;
    isLaunchingRemoteRef.current = false;
    pendingOverviewRefreshRef.current = false;
    pendingFinishedSyncRef.current = false;
    trackedLocationsRef.current.clear();
    return () => {
      activeSession.current = null;
      if (autoSyncTimerRef.current !== undefined) {
        window.clearTimeout(autoSyncTimerRef.current);
        autoSyncTimerRef.current = undefined;
      }
    };
  }, [session]);

  const refreshOverview = useCallback(
    async (
      includeLocalGaps = false,
      refreshOptions?: { forceSyncFinished?: boolean },
    ) => {
      if (!libraryReady || !isCurrent()) return null;
      const request = ++overviewRequest.current;
      const forceSyncFinished = Boolean(refreshOptions?.forceSyncFinished);
      try {
        if (includeLocalGaps) {
          setIsCheckingGaps(true);
        }
        const next = await getMangaConOverview({
          libraryDatabasePath: databasePath,
          includeLocalGaps,
        });
        if (!isCurrent() || request !== overviewRequest.current || !next || typeof next !== "object") {
          return null;
        }
        if (next.workerEpoch !== undefined) {
          if (next.workerEpoch < workerEpoch.current) return null;
          workerEpoch.current = next.workerEpoch;
        }
        setOverview((prev) => {
          if (!includeLocalGaps && prev && prev.localGaps.length > 0) {
            return {
              ...next,
              localGaps: prev.localGaps,
              localGapsCount: prev.localGapsCount,
            };
          }
          return next;
        });

        const prevActive = prevActiveTasksRef.current;
        const currentActive = next.taskStatus?.activeTasks ?? 0;
        prevActiveTasksRef.current = currentActive;

        const prevFinished = prevFinishedTasksRef.current;
        const currentFinished = next.taskStatus?.finishedTasks ?? 0;
        prevFinishedTasksRef.current = currentFinished;

        const wasRunning = wasProcessRunningRef.current;
        const nowRunning = Boolean(next.isProcessRunning);
        wasProcessRunningRef.current = nowRunning;

        if (
          !nowRunning &&
          !next.updateCheckProgress &&
          !isLaunchingRemoteRef.current
        ) {
          setIsMonitoringRemote(false);
        }

        const anyTaskNewlyFinished =
          prevFinished !== null && currentFinished > prevFinished;
        const allTasksJustCompleted = prevActive > 0 && currentActive === 0;
        const processJustStopped = wasRunning && !nowRunning;

        if (anyTaskNewlyFinished || allTasksJustCompleted || forceSyncFinished) {
          const newlyCompleted =
            next.taskStatus?.recentlyFinishedLocations ??
            next.taskStatus?.affectedLocations ??
            [];
          for (const loc of newlyCompleted) {
            trackedLocationsRef.current.add(loc);
          }
        }

        if (
          allTasksJustCompleted ||
          processJustStopped ||
          !nowRunning ||
          forceSyncFinished
        ) {
          if (trackedLocationsRef.current.size > 0) {
            flushTrackedLocations(true);
          }
          if (
            allTasksJustCompleted &&
            autoCloseProcess &&
            (next.taskStatus?.failedTasks ?? 0) === 0
          ) {
            void Promise.resolve(stopMangaConApp()).then(() => {
              if (!isCurrent()) return;
              showToastRef.current("全部章节已下载入库，已自动关闭后台下载进程");
            });
          }
        } else if (anyTaskNewlyFinished && trackedLocationsRef.current.size > 0) {
          if (autoSyncTimerRef.current === undefined) {
            autoSyncTimerRef.current = window.setTimeout(() => {
              autoSyncTimerRef.current = undefined;
              flushTrackedLocations(true);
            }, AUTO_SYNC_DEBOUNCE_MS);
          }
        }
        return next;
      } catch {
        return null;
      } finally {
        if (includeLocalGaps && isCurrent()) {
          setIsCheckingGaps(false);
        }
      }
    },
    [databasePath, libraryReady, autoCloseProcess, flushTrackedLocations, isCurrent],
  );

  const triggerAutoRemoteCheck = useCallback(async () => {
    if (!libraryReady || !isCurrent() || !policyLoaded || offlineMode || isLaunchingRemoteRef.current) return;
    isLaunchingRemoteRef.current = true;
    try {
      setIsMonitoringRemote(true);
      await launchMangaConApp({ mangaConDatabasePath: databasePath, automatic: true });
      if (!isCurrent()) return;
      isLaunchingRemoteRef.current = false;
      await refreshOverview(false);
    } catch {
      if (!isCurrent()) return;
      isLaunchingRemoteRef.current = false;
      setIsMonitoringRemote(false);
    }
  }, [databasePath, libraryReady, isCurrent, offlineMode, policyLoaded, refreshOverview]);

  useEffect(() => {
    void refreshOverview(false);
  }, [refreshOverview]);

  useEffect(() => {
    if (!policyLoaded || offlineMode) {
      hasStartedInitialAutoCheckRef.current = false;
      return;
    }
    if (hasStartedInitialAutoCheckRef.current) {
      return;
    }
    hasStartedInitialAutoCheckRef.current = true;
    void triggerAutoRemoteCheck();
  }, [policyLoaded, offlineMode, triggerAutoRemoteCheck]);

  useEffect(() => {
    if (!policyLoaded || offlineMode) {
      return;
    }
    const timer = window.setInterval(() => {
      void triggerAutoRemoteCheck();
    }, AUTO_UPDATE_CHECK_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [policyLoaded, offlineMode, triggerAutoRemoteCheck]);

  const isProcessRunning = Boolean(overview?.isProcessRunning);
  const isCheckingUpdates = Boolean(overview?.updateCheckProgress);
  const suppressLiveProgressRef = useRef<boolean>(false);
  suppressLiveProgressRef.current = pausedUiUpdates && !isOpen;

  useEffect(() => {
    if (!libraryReady) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const key = databaseKey(databasePath);
    void listenMangaConWorkerEvent((event) => {
      if (cancelled || !isCurrent() || (event.databasePath && databaseKey(event.databasePath) !== key)) {
        return;
      }
      if (event.workerEpoch !== undefined) {
        if (event.workerEpoch < workerEpoch.current) return;
        workerEpoch.current = event.workerEpoch;
      }
      const isDownloadTerminal =
        event.kind === "task-completed" ||
        event.kind === "downloader-finished";
      const isCheckTerminal =
        event.kind === "update-check-finished" ||
        event.kind === "checker-finished";
      if (isDownloadTerminal || isCheckTerminal) {
        if (suppressLiveProgressRef.current) {
          // Keep ReaderView free of background re-renders, but record terminal signals
          // so leaving reading mode immediately reconciles overview + targeted shelf sync.
          pendingOverviewRefreshRef.current = true;
          if (isDownloadTerminal) {
            pendingFinishedSyncRef.current = true;
          }
        } else {
          void refreshOverview(false);
        }
        return;
      }
      // When reading a comic with UpdateCenter closed, skip live page-by-page state updates
      // so `<ReaderView />` experiences zero background re-renders.
      if (suppressLiveProgressRef.current) {
        return;
      }
      setOverview((prev) => {
        if (!prev) {
          return prev;
        }
        const tp = event.taskProgress ?? null;
        const nextTasks = tp
          ? prev.taskStatus.recentTasks.map((t) =>
              t.taskId === tp.taskId
                ? {
                    ...t,
                    downloadedPages: tp.downloadedPages,
                    totalPages: tp.totalPages > 0 ? tp.totalPages : t.totalPages,
                  }
                : t,
            )
          : prev.taskStatus.recentTasks;
        return {
          ...prev,
          isProcessRunning: event.isRunning,
          updateCheckProgress: event.updateCheckProgress ?? null,
          taskStatus: {
            ...prev.taskStatus,
            lastErrorMessage: event.lastError ?? prev.taskStatus.lastErrorMessage,
            recentTasks: nextTasks,
          },
        };
      });
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [databasePath, libraryReady, isCurrent, refreshOverview]);

  // Refresh once when returning from quiet reading mode (or opening UpdateCenter
  // after a terminal worker event arrived during reading) so badges and newly
  // downloaded chapters sync immediately.
  const prevPausedRef = useRef(pausedUiUpdates);
  const prevSuppressedRef = useRef(pausedUiUpdates && !isOpen);
  useEffect(() => {
    const suppressed = pausedUiUpdates && !isOpen;
    const leftReading = prevPausedRef.current && !pausedUiUpdates;
    const leftSuppressed = prevSuppressedRef.current && !suppressed;
    prevPausedRef.current = pausedUiUpdates;
    prevSuppressedRef.current = suppressed;
    if (leftReading || (leftSuppressed && pendingOverviewRefreshRef.current)) {
      const forceSyncFinished = pendingFinishedSyncRef.current;
      pendingOverviewRefreshRef.current = false;
      pendingFinishedSyncRef.current = false;
      void refreshOverview(false, { forceSyncFinished });
    }
  }, [pausedUiUpdates, isOpen, refreshOverview]);

  // Low-frequency fallback heartbeat (event bus handles real-time progress; completely paused during reading)
  useEffect(() => {
    if (pausedUiUpdates && !isOpen) {
      return;
    }
    if (!isOpen && !isProcessRunning && !isMonitoringRemote && !isCheckingUpdates) {
      return;
    }
    const intervalMs = isOpen ? 4000 : 10000;
    const timer = window.setInterval(() => {
      if (pollInFlightRef.current) {
        return;
      }
      pollInFlightRef.current = true;
      void refreshOverview(false).finally(() => {
        if (isCurrent()) pollInFlightRef.current = false;
      });
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [
    isOpen,
    pausedUiUpdates,
    isProcessRunning,
    isMonitoringRemote,
    isCheckingUpdates,
    refreshOverview,
    isCurrent,
  ]);

  function toggleAutoClose(next: boolean) {
    setAutoCloseProcess(next);
    try {
      window.localStorage.setItem(AUTO_CLOSE_STORAGE_KEY, next ? "1" : "0");
    } catch {
      // Ignore storage errors
    }
  }

  async function handleQueueUpdates(params?: {
    selectedVolumeIds?: number[];
    includeLocalGaps?: boolean;
  }) {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      const result = await queueMangaConUpdates({
        libraryDatabasePath: databasePath,
        selectedVolumeIds: params?.selectedVolumeIds,
        includeLocalGaps: params?.includeLocalGaps ?? false,
      });
      if (!isCurrent()) return;
      prevActiveTasksRef.current = Math.max(1, result.queued);
      await refreshOverview(params?.includeLocalGaps ?? false);
      if (!isCurrent()) return;
      if (result.queued > 0) {
        showToast(
          result.confirm.clicked
            ? `已加入 ${result.queued} 话下载队列并自动确认后台下载`
            : `已加入 ${result.queued} 话下载队列，正在后台启动下载`,
        );
      } else if (result.skippedExisting > 0) {
        showToast(`队列中已有 ${result.skippedExisting} 话待下载任务，已唤醒继续下载`);
      } else {
        showToast("当前没有需要加入队列的更新章节");
      }
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleRepairFailed() {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      const result = await repairMangaConFailedTasks({ mangaConDatabasePath: databasePath });
      if (!isCurrent()) return;
      if (result.requeued > 0) {
        prevActiveTasksRef.current = result.requeued;
        showToast(`已重排 ${result.requeued} 话失败任务并启动重试`);
      } else {
        showToast("当前没有失败任务需要重试");
      }
      await refreshOverview(false);
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleResumeUnfinished() {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      const result = await resumeMangaConUnfinishedTasks({ mangaConDatabasePath: databasePath });
      if (!isCurrent()) return;
      if (result.totalUnfinished > 0) {
        prevActiveTasksRef.current = result.totalUnfinished;
        showToast(`已唤醒继续 ${result.totalUnfinished} 话未完成下载任务`);
      } else {
        showToast("当前没有未完成的下载任务");
      }
      await refreshOverview(false);
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleClearFinished() {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      const result = await clearMangaConFinishedTasks({ mangaConDatabasePath: databasePath });
      if (!isCurrent()) return;
      if (result.affectedLocations.length > 0) {
        await onSyncLocations(result.affectedLocations, true);
      }
      await refreshOverview(false);
      if (!isCurrent()) return;
      showToast(`已清理 ${result.cleared} 条已完成下载记录并同步对应漫画`);
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleToggleWebpOriginal(preferWebp: boolean) {
    try {
      const webpToPng = await setMangaConWebpToPng({
        mangaConDatabasePath: databasePath,
        enabled: !preferWebp,
      });
      if (!isCurrent()) return;
      setOverview((prev) => (prev ? { ...prev, webpToPng } : prev));
      showToast(
        !webpToPng
          ? "已开启直存 WebP 原图（免转 PNG，节省约 60% 磁盘空间）"
          : "已恢复下载后将 WebP 转为 PNG 格式",
      );
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    }
  }

  async function handleLaunchRemoteCheck() {
    if (isBusy) {
      return;
    }
    if (!policyLoaded || offlineMode) {
      showToast(policyLoaded ? "当前书架已开启纯离线模式" : "请等待书架策略读取完成");
      return;
    }
    setIsBusy(true);
    try {
      await launchMangaConApp({ mangaConDatabasePath: databasePath });
      if (!isCurrent()) return;
      setIsMonitoringRemote(true);
      await refreshOverview(false);
      if (!isCurrent()) return;
      showToast("已启动后台远端新番检测，新发现的章节将实时显示在列表中");
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleStopProcess() {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      await stopMangaConApp();
      if (!isCurrent()) return;
      setIsMonitoringRemote(false);
      await refreshOverview(false);
      if (!isCurrent()) return;
      showToast("已关闭后台进程");
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleParseUrl(urlInput: string): Promise<ParsedMangaUrlResult | null> {
    const trimmed = urlInput.trim();
    if (!trimmed) {
      setParseError("请输入漫画详情页网址（例如拷贝漫画、漫画柜、动漫屋等）");
      return null;
    }
    setIsParsingUrl(true);
    setParseError(null);
    try {
      const result = await parseMangaConUrl({
        url: trimmed,
        libraryDatabasePath: databasePath,
      });
      if (!isCurrent()) return null;
      setParsedManga(result);
      showToast(`已解析《${result.name}》，共 ${result.totalChapters} 话`);
      return result;
    } catch (cause) {
      if (!isCurrent()) return null;
      const msg = cause instanceof Error ? cause.message : String(cause);
      setParseError(msg);
      showToast(msg);
      return null;
    } finally {
      if (isCurrent()) setIsParsingUrl(false);
    }
  }

  function handleClearParsedManga() {
    setParsedManga(null);
    setParseError(null);
    setPendingImportUrl("");
  }

  function openImportWithUri(uriOrUrl: string) {
    const trimmed = uriOrUrl.trim();
    if (!trimmed) {
      return;
    }
    setPendingImportUrl(trimmed);
    setIsOpen(true);
    void handleParseUrl(trimmed);
  }

  async function handleImportParsedManga(params: {
    selectedVolumeKeys: string[];
    addToFavorites: boolean;
    customLocation?: string;
  }): Promise<boolean> {
    if (!parsedManga || isBusy) {
      return false;
    }
    setIsBusy(true);
    try {
      const preferNativeWebp = overview ? !overview.webpToPng : true;
      const result = await importMangaConUrl({
        request: {
          uri: parsedManga.uri,
          name: parsedManga.name,
          domain: parsedManga.domain ?? null,
          location: params.customLocation?.trim() || parsedManga.location,
          authors: parsedManga.authors,
          finished: parsedManga.finished ?? null,
          coverUrl: parsedManga.coverUrl ?? null,
          canonicalUrl: parsedManga.canonicalUrl,
          sections: parsedManga.sections.map((sec) => ({
            name: sec.name ?? null,
            volumes: sec.volumes.map((v) => ({
              key: v.key,
              title: v.title,
            })),
          })),
          selectedVolumeKeys: params.selectedVolumeKeys,
          addToFavorites: params.addToFavorites,
          preferNativeWebp,
          libraryDatabasePath: databasePath,
          favoriteInLibrary: false,
        },
      });
      if (!isCurrent()) return false;
      for (const loc of result.affectedLocations) {
        trackedLocationsRef.current.add(loc);
      }
      if (result.queued > 0) {
        prevActiveTasksRef.current = Math.max(1, result.queued);
      }
      await refreshOverview(false);
      if (!isCurrent()) return false;
      await onLibraryChanged?.();
      if (result.queued > 0) {
        showToast(
          `已导入《${result.name}》并加入 ${result.queued} 话下载队列，下载完成后将自动同步到书架`,
        );
      } else if (result.addedToFavorites) {
        showToast(`已将《${result.name}》加入连载追更收藏（共记录 ${result.totalVolumesSaved} 话）`);
      } else if (result.skippedExisting > 0) {
        showToast(`所选 ${result.skippedExisting} 话已在下载队列中，已唤醒后台下载`);
      }
      return true;
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
      return false;
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleCancelTask(taskId: number, label: string) {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      const result = await cancelMangaConTasks({ mangaConDatabasePath: databasePath, taskIds: [taskId] });
      await refreshOverview(false);
      if (!isCurrent()) return;
      if (result.cancelled > 0) {
        showToast(`已取消任务：${label}`);
      } else {
        showToast("该任务已完成或不在队列中");
      }
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handleCancelMangaTasks(uri: string, mangaLocation: string) {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      const result = await cancelMangaConTasks({ mangaConDatabasePath: databasePath, uri });
      await refreshOverview(false);
      if (!isCurrent()) return;
      if (result.cancelled > 0) {
        showToast(`已取消《${mangaLocation}》的 ${result.cancelled} 个排队任务`);
      } else {
        showToast(`《${mangaLocation}》当前没有未完成的排队任务`);
      }
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  async function handlePrioritizeManga(uri: string, mangaLocation: string) {
    if (isBusy) {
      return;
    }
    setIsBusy(true);
    try {
      const moved = await prioritizeMangaConManga({ mangaConDatabasePath: databasePath, uri });
      await refreshOverview(false);
      if (!isCurrent()) return;
      if (moved > 0) {
        showToast(`已将《${mangaLocation}》的 ${moved} 个章节置顶优先下载`);
      } else {
        showToast(`《${mangaLocation}》当前没有可调整顺序的排队任务`);
      }
    } catch (cause) {
      if (isCurrent()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (isCurrent()) setIsBusy(false);
    }
  }

  return {
    overview,
    isOpen,
    setIsOpen,
    isBusy,
    isCheckingGaps,
    isMonitoringRemote,
    autoCloseProcess,
    isParsingUrl,
    parsedManga,
    parseError,
    pendingImportUrl,
    toggleAutoClose,
    refreshOverview,
    handleQueueUpdates,
    handleRepairFailed,
    handleResumeUnfinished,
    handleClearFinished,
    handleToggleWebpOriginal,
    handleLaunchRemoteCheck,
    handleStopProcess,
    handleParseUrl,
    handleClearParsedManga,
    handleImportParsedManga,
    handleCancelTask,
    handleCancelMangaTasks,
    handlePrioritizeManga,
    openImportWithUri,
  };
}
