import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  allowAssetRoot,
  batchUpdateComics,
  cancelLibraryScan,
  checkSingleMangaUpdate,
  clearReadProgress,
  createCollection,
  deleteCollection,
  deleteLibraryComic,
  deleteMissingComics,
  dismissAllComicUpdates,
  dismissComicUpdate,
  getPageThumbnails,
  isRecycleBinUnavailableError,
  listBookmarks,
  listChapterPageMetas,
  listChapterPages,
  listCollections,
  listenLibraryFsChanged,
  listenLanProgress,
  type LanProgress,
  listenScanProgress,
  loadLibrary,
  markChaptersReadUpTo,
  packLooseChaptersToCbz,
  pathIsDirectory,
  peekChapterFirstPage,
  pickCoverImageFile,
  pickDirectory,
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
  setReaderPrefs,
  slimComicsToWebpCbz,
  syncTargetedLibrary,
  syncTargetedLibraryDelta,
  toggleBookmark,
  updateCollectionComics,
  updateComicMetadata,
} from "../lib/api";
import {
  applyLibraryDelta,
  mergeComicsPreservingRefs,
} from "../lib/comicMerge";
import {
  cacheRootForPath,
  databasePathFor,
  loadStoredPaths,
  saveStoredPaths,
} from "../lib/defaults";
import type { ConfirmFn } from "./useConfirm";
import type {
  ComicCollection,
  LibraryComic,
  LibraryPaths,
  LocalChapter,
  ScanProgress,
  WebpSlimReport,
} from "../lib/types";
import type { ReaderService } from "../features/reader/ReaderView";

export type ReaderReturn = "library" | "series";
export const FS_CHANGE_DEBOUNCE_MS = 800;
const SCAN_PROGRESS_THROTTLE_MS = 100;

function mergePaths(
  current: LibraryPaths,
  patch: Partial<LibraryPaths>,
): LibraryPaths {
  return {
    bookshelfRoot: patch.bookshelfRoot || current.bookshelfRoot,
    databasePath: patch.databasePath || current.databasePath,
    extraRoots: patch.extraRoots ?? current.extraRoots ?? [],
  };
}

function allowRoots(paths: LibraryPaths) {
  void allowAssetRoot(paths.bookshelfRoot).catch(() => undefined);
  for (const extra of paths.extraRoots ?? []) {
    void allowAssetRoot(extra).catch(() => undefined);
  }
}

function idleStatus(comicCount: number, baselineCompleted: boolean): string {
  if (comicCount > 0) {
    return `已载入 ${comicCount} 部本地漫画`;
  }
  return baselineCompleted
    ? "书库为空，扫描本地书架即可开始"
    : "书库为空，先导入现有书库作为基准";
}

export function useLibrarySession(
  showToast: (message: string) => void,
  confirm: ConfirmFn,
) {
  const [paths, setPaths] = useState<LibraryPaths>(loadStoredPaths);
  const [comics, setComics] = useState<LibraryComic[]>([]);
  const [collections, setCollections] = useState<ComicCollection[]>([]);
  const [seriesComic, setSeriesComic] = useState<LibraryComic>();
  const [selectedComic, setSelectedComic] = useState<LibraryComic>();
  const [readerChapterId, setReaderChapterId] = useState<string | null>(null);
  const [readerReturn, setReaderReturn] = useState<ReaderReturn>("library");
  const [seriesChapters, setSeriesChapters] = useState<LocalChapter[]>([]);
  const [seriesChaptersMessage, setSeriesChaptersMessage] = useState("加载中…");
  const [statusMessage, setStatusMessage] = useState("正在准备漫画书架…");
  const [isScanning, setIsScanning] = useState(false);
  const [scanProgress, setScanProgress] = useState<ScanProgress>();
  const [failedItems, setFailedItems] = useState<
    Array<{ title: string; error: string }>
  >([]);
  const [bookshelfMissing, setBookshelfMissing] = useState(false);
  const [baselineCompleted, setBaselineCompleted] = useState(false);
  const scanCancelledRef = useRef(false);
  const scanningRef = useRef(false);
  const [libraryReady, setLibraryReady] = useState(false);
  const [remoteProgress, setRemoteProgress] = useState<LanProgress>();
  const pendingFullScanRef = useRef(false);
  const deltaActiveRef = useRef(false);
  const fsRetryRef = useRef(false);
  const quietScanRef = useRef(false);
  const silentScanRef = useRef(false);
  const pathsRef = useRef(paths);
  pathsRef.current = paths;
  const comicsRef = useRef(comics);
  comicsRef.current = comics;
  const seriesComicRef = useRef(seriesComic);
  seriesComicRef.current = seriesComic;
  const selectedComicRef = useRef(selectedComic);
  selectedComicRef.current = selectedComic;
  const readerReturnRef = useRef(readerReturn);
  readerReturnRef.current = readerReturn;
  const baselineCompletedRef = useRef(baselineCompleted);
  baselineCompletedRef.current = baselineCompleted;
  const showToastRef = useRef(showToast);
  showToastRef.current = showToast;
  const confirmRef = useRef(confirm);
  confirmRef.current = confirm;
  const lastScanAtRef = useRef(0);
  const fsChangeTimerRef = useRef<number | undefined>(undefined);
  const pendingFsChangedPathsRef = useRef<Set<string>>(new Set());
  const scanProgressThrottleRef = useRef<{
    lastEmitAt: number;
    pending?: ScanProgress;
    timerId?: number;
  }>({ lastEmitAt: 0 });
  const chaptersRequestIdRef = useRef(0);
  const pendingSaveProgressRef = useRef<Promise<void> | null>(null);
  const pendingTargetedLocationsRef = useRef<Set<string>>(new Set());
  const pendingTargetedQuietRef = useRef<boolean>(true);
  const bookshelfEpochRef = useRef<number>(0);
  const saveProgressSeqRef = useRef<Map<string, number>>(new Map());
  const readerPrefsSeqRef = useRef<Map<string, number>>(new Map());

  function matchUpdatedComic(
    list: LibraryComic[],
    current: LibraryComic | undefined,
  ): LibraryComic | undefined {
    if (!current) {
      return undefined;
    }
    const byId = list.find((comic) => comic.id === current.id);
    if (byId) {
      return byId;
    }
    if (current.localPath) {
      const byPath = list.find((comic) => comic.localPath === current.localPath);
      if (byPath) {
        return byPath;
      }
    }
    if (current.location) {
      return list.find((comic) => comic.location === current.location);
    }
    return undefined;
  }

  const setComicsPreservingRefs = useCallback((incoming: LibraryComic[]) => {
    setComics((current) => mergeComicsPreservingRefs(current, incoming));
  }, []);

  const replaceComic = useCallback((next: LibraryComic) => {
    setComics((current) =>
      current.map((comic) => (comic.id === next.id ? next : comic)),
    );
    setSelectedComic((current) =>
      current && current.id === next.id ? { ...current, ...next } : current,
    );
    setSeriesComic((current) =>
      current && current.id === next.id ? { ...current, ...next } : current,
    );
  }, []);

  const readerService: ReaderService = useMemo(
    () => ({
      scanChapters: (comicId: string, comicDirectory: string, force?: boolean) =>
        scanLocalChapters({
          comicId,
          comicDirectory,
          databasePath: paths.databasePath,
          force,
        }),
      listPages: (chapterPath: string) =>
        listChapterPages({
          chapterPath,
          bookshelfRoot: cacheRootForPath(chapterPath, paths),
        }),
      listPageMetas:
        typeof listChapterPageMetas === "function"
          ? (chapterPath: string) =>
              listChapterPageMetas({
                chapterPath,
                bookshelfRoot: cacheRootForPath(chapterPath, paths),
              })
          : undefined,
      peekFirstPage: async (chapterPath: string) =>
        (await peekChapterFirstPage(chapterPath)) ?? undefined,
      getPageThumbnails: (pagePaths: string[]) => {
        if (pagePaths.length === 0 || typeof getPageThumbnails !== "function") {
          return Promise.resolve([]);
        }
        return getPageThumbnails({
          bookshelfRoot: cacheRootForPath(pagePaths[0], paths),
          pagePaths,
        });
      },
      listBookmarks: (comicId: string) => {
        if (typeof listBookmarks !== "function") {
          return Promise.resolve([]);
        }
        return listBookmarks({
          databasePath: paths.databasePath,
          comicId,
        });
      },
      toggleBookmark: async (params: {
        comicId: string;
        chapterId: string;
        chapterTitle: string;
        pageIndex: number;
      }) => {
        if (typeof toggleBookmark !== "function") {
          return [];
        }
        const nextList = await toggleBookmark({
          databasePath: paths.databasePath,
          comicId: params.comicId,
          chapterId: params.chapterId,
          chapterTitle: params.chapterTitle,
          pageIndex: params.pageIndex,
        });
        setComics((current) =>
          current.map((c) =>
            c.id === params.comicId
              ? { ...c, bookmarkCount: nextList.length }
              : c,
          ),
        );
        return nextList;
      },
      saveProgress: async (comicId: string, chapterId: string, page: number) => {
        setSeriesChapters((current) => {
          if (current.length === 0 || current[0]?.comicId !== comicId) {
            return current;
          }
          const target = current.find((ch) => ch.id === chapterId);
          const targetOrd = target?.ordinal;
          return current.map((ch) => {
            if (ch.id === chapterId) {
              return { ...ch, readProgressPage: page, isUpdated: false };
            }
            if (
              ch.isUpdated &&
              typeof targetOrd === "number" &&
              typeof ch.ordinal === "number" &&
              ch.ordinal <= targetOrd
            ) {
              return { ...ch, isUpdated: false };
            }
            return ch;
          });
        });
        const epoch = bookshelfEpochRef.current;
        const seq = (saveProgressSeqRef.current.get(comicId) ?? 0) + 1;
        saveProgressSeqRef.current.set(comicId, seq);
        const task = (async () => {
          const next = await saveReadProgress({
            databasePath: paths.databasePath,
            comicId,
            chapterId,
            page,
          });
          if (
            !next ||
            epoch !== bookshelfEpochRef.current ||
            saveProgressSeqRef.current.get(comicId) !== seq
          ) {
            return;
          }
          setComics((current) =>
            current.map((comic) => (comic.id === next.id ? next : comic)),
          );
          setSelectedComic((current) => {
            if (!current || current.id !== next.id) {
              return current;
            }
            if (
              current.lastReadChapterId === next.lastReadChapterId &&
              current.lastReadChapterTitle === next.lastReadChapterTitle &&
              current.lastReadChapterOrdinal === next.lastReadChapterOrdinal &&
              current.readProgressPage === next.readProgressPage &&
              current.lastReadAt === next.lastReadAt &&
              current.shelfUpdateNote === next.shelfUpdateNote
            ) {
              return current;
            }
            return {
              ...current,
              readProgressPage: next.readProgressPage,
              lastReadChapterId: next.lastReadChapterId,
              lastReadChapterTitle: next.lastReadChapterTitle,
              lastReadChapterOrdinal: next.lastReadChapterOrdinal,
              lastReadChapterPages: next.lastReadChapterPages,
              lastReadAt: next.lastReadAt,
              shelfUpdateNote: next.shelfUpdateNote,
            };
          });
          setSeriesComic((current) =>
            current && current.id === next.id ? { ...current, ...next } : current,
          );
        })();
        pendingSaveProgressRef.current = task;
        await task;
      },
      recordTelemetry:
        typeof recordReadingTelemetry === "function"
          ? (
              comicId: string,
              chapterId: string,
              newlyReadPages: number,
              durationSeconds: number,
            ) =>
              recordReadingTelemetry(
                comicId,
                chapterId,
                newlyReadPages,
                durationSeconds,
                paths.bookshelfRoot,
              )
          : undefined,
    }),
    [paths.databasePath, paths.bookshelfRoot, paths.extraRoots],
  );

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const normalize = (s: string) => s.replaceAll("\\", "/").toLowerCase();
    void listenLanProgress((event) => {
      if (disposed || normalize(event.databasePath) !== normalize(pathsRef.current.databasePath)) return;
      if (event.comicId === selectedComicRef.current?.id) {
        setRemoteProgress(event);
      }
      setComics((current) => current.map((book) => book.id === event.comicId ? event.comic : book));
      setSeriesComic((book) => book?.id === event.comicId ? event.comic : book);
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    }).catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    setRemoteProgress(undefined);
  }, [selectedComic?.id, paths.databasePath]);

  const runScan = useCallback(
    async (
      scanPaths: LibraryPaths,
      quiet = false,
      options?: { fullScan?: boolean; targetLocations?: string[]; silent?: boolean; fsDelta?: boolean },
    ) => {
      if (scanningRef.current) {
        if (options?.fsDelta) return; // Paths stay queued until the current writer finishes.
        if (options?.fullScan || (!quiet && deltaActiveRef.current)) pendingFullScanRef.current = true;
        if (options?.targetLocations && options.targetLocations.length > 0) {
          for (const loc of options.targetLocations) {
            pendingTargetedLocationsRef.current.add(loc);
          }
          if (!quiet) {
            pendingTargetedQuietRef.current = false;
          }
        }
        if (!quiet && quietScanRef.current) {
          quietScanRef.current = false;
          silentScanRef.current = false;
          setIsScanning(true);
          setStatusMessage("正在扫描本地书架…");
        }
        return;
      }
      const scanEpoch = bookshelfEpochRef.current;
      const isSilentBackground =
        Boolean(options?.silent) || (quiet && Boolean(options?.targetLocations));
      scanningRef.current = true;
      const eventPaths = options?.fsDelta ? Array.from(pendingFsChangedPathsRef.current) : [];
      deltaActiveRef.current = Boolean(options?.fsDelta);
      if (options?.fsDelta) pendingFsChangedPathsRef.current.clear();
      quietScanRef.current = quiet;
      silentScanRef.current = isSilentBackground;
      scanCancelledRef.current = false;
      if (!isSilentBackground) {
        setIsScanning(true);
        setScanProgress({ scanned: 0, total: 0, currentTitle: "" });
        if (!quiet) {
          setStatusMessage("正在扫描本地书架…");
        }
      }
      try {
        if (options?.fsDelta && typeof syncTargetedLibraryDelta === "function") {
          const delta = await syncTargetedLibraryDelta(
            eventPaths, scanPaths.bookshelfRoot, scanPaths.extraRoots ?? [],
          );
          if (scanEpoch !== bookshelfEpochRef.current || !delta) return;
          lastScanAtRef.current = Date.now();
          const merged = applyLibraryDelta(comicsRef.current, delta);
          comicsRef.current = merged;
          setComics((current) => applyLibraryDelta(current, delta));
          const removed = new Set(delta.deletedIds);
          const update = (book?: LibraryComic) =>
            !book || removed.has(book.id) ? undefined : matchUpdatedComic(delta.upserted, book) ?? book;
          setSelectedComic(update);
          setSeriesComic(update);
          setStatusMessage(idleStatus(merged.length, baselineCompletedRef.current));
          if (delta.failedItems?.length) {
            setFailedItems(delta.failedItems);
            throw new Error(delta.failedItems[0].error);
          }
          fsRetryRef.current = false;
          return;
        }
        const result = options?.fullScan
          ? await scanLibraryFull(scanPaths)
          : options?.targetLocations
            ? await syncTargetedLibrary(scanPaths, {
                targetLocations: options.targetLocations,
              })
            : await scanLibrary(scanPaths);
        if (scanEpoch !== bookshelfEpochRef.current) {
          return;
        }
        const effectiveQuiet = quietScanRef.current;
        lastScanAtRef.current = Date.now();
        const mergedList = mergeComicsPreservingRefs(
          comicsRef.current,
          result.comics,
        );
        comicsRef.current = mergedList;
        setComics(mergedList);
        setBaselineCompleted(Boolean(result.baselineCompleted));
        setPaths((current) =>
          mergePaths(current, {
            bookshelfRoot: result.bookshelfRoot,
            databasePath: result.databasePath,
          }),
        );
        setSelectedComic((current) => matchUpdatedComic(mergedList, current));
        setSeriesComic((current) => matchUpdatedComic(mergedList, current));
        const failed = result.failed ? `，失败 ${result.failed}` : "";
        const failedHint = result.failedItems?.[0]
          ? `（${result.failedItems[0].title}: ${result.failedItems[0].error}）`
          : "";
        setFailedItems(result.failedItems ?? []);
        const changed = result.added + result.updated > 0;
        const summary = scanCancelledRef.current
          ? `扫描已停止：新增 ${result.added}，有变化 ${result.updated}`
          : result.establishedBaseline
            ? result.added > 0
              ? `已导入现有书库 ${result.added} 部，已作为基准。它们不会标成更新。`
              : "已建立书库基准。之后新增的书和话会排在前面，并在封面标出更新话数。"
            : effectiveQuiet && changed
              ? `书架有更新：新书 ${result.added}，新内容 ${result.updated}${failed}${failedHint}`
              : `扫描完成：新增 ${result.added}，有变化 ${result.updated}，未变 ${result.unchanged ?? 0}，未匹配 ${result.missing}${failed}${failedHint}`;
        setStatusMessage(
          idleStatus(result.comics.length, Boolean(result.baselineCompleted)),
        );
        if (
          !silentScanRef.current &&
          (!effectiveQuiet ||
            changed ||
            result.failed ||
            result.establishedBaseline ||
            scanCancelledRef.current)
        ) {
          showToastRef.current(summary);
        }
      } catch (cause) {
        if (scanEpoch !== bookshelfEpochRef.current) return;
        const message = cause instanceof Error ? cause.message : String(cause);
        if (options?.fsDelta && !fsRetryRef.current) {
          fsRetryRef.current = true;
          for (const path of eventPaths) pendingFsChangedPathsRef.current.add(path);
          if (fsChangeTimerRef.current === undefined) {
            fsChangeTimerRef.current = window.setTimeout(() => {
              fsChangeTimerRef.current = undefined;
              void runScan(pathsRef.current, true, { fsDelta: true, silent: true });
            }, FS_CHANGE_DEBOUNCE_MS);
          }
          return;
        }
        fsRetryRef.current = false;
        setStatusMessage(message);
        if (!quietScanRef.current || options?.fsDelta) {
          showToastRef.current(message);
        }
      } finally {
        if (scanEpoch === bookshelfEpochRef.current) {
          scanningRef.current = false;
          deltaActiveRef.current = false;
          quietScanRef.current = false;
          silentScanRef.current = false;
          setIsScanning(false);
          if (scanProgressThrottleRef.current.timerId !== undefined) {
            window.clearTimeout(scanProgressThrottleRef.current.timerId);
            scanProgressThrottleRef.current.timerId = undefined;
          }
          scanProgressThrottleRef.current.pending = undefined;
          setScanProgress(undefined);
          if (pendingFullScanRef.current) {
            pendingFullScanRef.current = false;
            void runScan(scanPaths, false, { fullScan: true });
          } else if (
            !scanCancelledRef.current &&
            pendingTargetedLocationsRef.current.size > 0
          ) {
            const queuedLocations = Array.from(pendingTargetedLocationsRef.current);
            const queuedQuiet = pendingTargetedQuietRef.current;
            pendingTargetedLocationsRef.current.clear();
            pendingTargetedQuietRef.current = true;
            void runScan(scanPaths, queuedQuiet, {
              targetLocations: queuedLocations,
            });
          } else if (pendingFsChangedPathsRef.current.size && fsChangeTimerRef.current === undefined) {
            void runScan(pathsRef.current, true, { fsDelta: true, silent: true });
          }
        }
      }
    },
    [],
  );

  const applyPaths = useCallback(
    (nextPaths: LibraryPaths) => {
      const nextEpoch = bookshelfEpochRef.current + 1;
      bookshelfEpochRef.current = nextEpoch;
      setLibraryReady(false);
      pendingFullScanRef.current = false;
      fsRetryRef.current = false;
      saveProgressSeqRef.current.clear();
      readerPrefsSeqRef.current.clear();
      pendingTargetedLocationsRef.current.clear();
      pendingFsChangedPathsRef.current.clear();
      if (fsChangeTimerRef.current !== undefined) {
        window.clearTimeout(fsChangeTimerRef.current);
        fsChangeTimerRef.current = undefined;
      }
      if (scanningRef.current) {
        scanCancelledRef.current = true;
        scanningRef.current = false;
        deltaActiveRef.current = false;
        setIsScanning(false);
        setScanProgress(undefined);
        void cancelLibraryScan().catch(() => undefined);
      }
      const saved = saveStoredPaths(nextPaths);
      setPaths(saved);
      allowRoots(saved);
      setStatusMessage("已更新本地路径");
      showToastRef.current("已保存路径");
      void pathIsDirectory(saved.bookshelfRoot)
        .then((isDir) => {
          if (bookshelfEpochRef.current === nextEpoch) {
            setBookshelfMissing(!isDir);
          }
        })
        .catch(() => undefined);
      void loadLibrary(saved)
        .then(async (result) => {
          if (bookshelfEpochRef.current !== nextEpoch) {
            return;
          }
          setComicsPreservingRefs(result.comics);
          setBaselineCompleted(Boolean(result.baselineCompleted));
          const merged = mergePaths(saved, {
            bookshelfRoot: result.bookshelfRoot,
            databasePath: result.databasePath,
          });
          setPaths(merged);
          setLibraryReady(true);
          setStatusMessage(
            idleStatus(result.comics.length, Boolean(result.baselineCompleted)),
          );
          const exists = await pathIsDirectory(merged.bookshelfRoot);
          if (exists && bookshelfEpochRef.current === nextEpoch) {
            await runScan(merged, true);
          }
        })
        .catch((cause) => {
          if (bookshelfEpochRef.current === nextEpoch) {
            setStatusMessage(cause instanceof Error ? cause.message : String(cause));
          }
        });
    },
    [runScan, setComicsPreservingRefs],
  );

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let fsUnlisten: (() => void) | undefined;
    let dropUnlisten: (() => void) | undefined;
    const initialPaths = loadStoredPaths();

    const initialEpoch = bookshelfEpochRef.current;

    void listenScanProgress((progress) => {
      if (cancelled || silentScanRef.current) {
        return;
      }
      const now = Date.now();
      const state = scanProgressThrottleRef.current;
      const isTerminal = progress.total > 0 && progress.scanned >= progress.total;
      if (
        isTerminal ||
        state.lastEmitAt === 0 ||
        now - state.lastEmitAt >= SCAN_PROGRESS_THROTTLE_MS
      ) {
        if (state.timerId !== undefined) {
          window.clearTimeout(state.timerId);
          state.timerId = undefined;
        }
        state.pending = undefined;
        state.lastEmitAt = now;
        setScanProgress(progress);
      } else {
        state.pending = progress;
        if (state.timerId === undefined) {
          const remaining = Math.max(
            16,
            SCAN_PROGRESS_THROTTLE_MS - (now - state.lastEmitAt),
          );
          state.timerId = window.setTimeout(() => {
            state.timerId = undefined;
            if (cancelled || silentScanRef.current || !state.pending) {
              state.pending = undefined;
              return;
            }
            const nextProg = state.pending;
            state.pending = undefined;
            state.lastEmitAt = Date.now();
            setScanProgress(nextProg);
          }, remaining);
        }
      }
    })
      .then((fn) => {
        if (cancelled) {
          fn();
          return;
        }
        unlisten = fn;
      })
      .catch(() => undefined);

    if (typeof listenLibraryFsChanged === "function") {
      void listenLibraryFsChanged((payload) => {
        if (cancelled) {
          return;
        }
        if (
          !payload ||
          !Array.isArray(payload.changedPaths) ||
          payload.changedPaths.length === 0
        ) {
          return;
        }
        for (const path of payload.changedPaths) {
          if (path?.trim()) pendingFsChangedPathsRef.current.add(path.trim());
        }
        if (fsChangeTimerRef.current !== undefined) {
          window.clearTimeout(fsChangeTimerRef.current);
        }
        fsChangeTimerRef.current = window.setTimeout(() => {
          fsChangeTimerRef.current = undefined;
          if (!cancelled && pendingFsChangedPathsRef.current.size) {
            void runScan(pathsRef.current, true, { fsDelta: true, silent: true });
          }
        }, FS_CHANGE_DEBOUNCE_MS);
      })
        .then((fn) => {
          if (cancelled) {
            fn();
            return;
          }
          fsUnlisten = fn;
        })
        .catch(() => undefined);
    }

    allowRoots(initialPaths);

    void pathIsDirectory(initialPaths.bookshelfRoot)
      .then((isDir) => {
        if (!cancelled && initialEpoch === bookshelfEpochRef.current) {
          setBookshelfMissing(!isDir);
        }
      })
      .catch(() => undefined);

    void import("@tauri-apps/api/webview")
      .then(({ getCurrentWebview }) => {
        if (cancelled) {
          return undefined;
        }
        return getCurrentWebview().onDragDropEvent((event) => {
          if (cancelled || event.payload.type !== "drop") {
            return;
          }
          const dropped = event.payload.paths[0];
          if (!dropped) {
            return;
          }
          void pathIsDirectory(dropped).then((isDir) => {
            if (cancelled) {
              return;
            }
            if (!isDir) {
              showToastRef.current("请拖入文件夹作为书架根目录");
              return;
            }
            void confirmRef.current(`将书架设为：\n${dropped}`).then((accepted) => {
              if (cancelled || !accepted) {
                return;
              }
              applyPaths({
                bookshelfRoot: dropped,
                databasePath: databasePathFor(dropped),
                extraRoots: loadStoredPaths().extraRoots,
              });
            });
          });
        });
      })
      .then((unlistenDrop) => {
        if (!unlistenDrop) {
          return;
        }
        if (cancelled) {
          unlistenDrop();
          return;
        }
        dropUnlisten = unlistenDrop;
      })
      .catch(() => undefined);

    loadLibrary(initialPaths)
      .then(async (result) => {
        if (cancelled || initialEpoch !== bookshelfEpochRef.current) {
          return;
        }
        setComicsPreservingRefs(result.comics);
        setBaselineCompleted(Boolean(result.baselineCompleted));
        const nextPaths = mergePaths(initialPaths, {
          bookshelfRoot: result.bookshelfRoot,
          databasePath: result.databasePath,
        });
        setPaths(nextPaths);
        setLibraryReady(true);
        setStatusMessage(
          idleStatus(result.comics.length, Boolean(result.baselineCompleted)),
        );
        const exists = await pathIsDirectory(nextPaths.bookshelfRoot);
        if (cancelled || !exists || initialEpoch !== bookshelfEpochRef.current) {
          return;
        }
        await runScan(nextPaths, true);
      })
      .catch((cause) => {
        if (cancelled || initialEpoch !== bookshelfEpochRef.current) {
          return;
        }
        setStatusMessage(cause instanceof Error ? cause.message : String(cause));
      });

    function onVisibility() {
      if (cancelled || document.visibilityState !== "visible") {
        return;
      }
      if (Date.now() - lastScanAtRef.current < 120_000) {
        return;
      }
      const stored = loadStoredPaths();
      const visibilityEpoch = bookshelfEpochRef.current;
      void pathIsDirectory(stored.bookshelfRoot).then((exists) => {
        if (
          !cancelled &&
          exists &&
          visibilityEpoch === bookshelfEpochRef.current
        ) {
          void runScan(stored, true);
        }
      });
    }
    document.addEventListener("visibilitychange", onVisibility);

    return () => {
      cancelled = true;
      if (fsChangeTimerRef.current !== undefined) {
        window.clearTimeout(fsChangeTimerRef.current);
        fsChangeTimerRef.current = undefined;
      }
      if (scanProgressThrottleRef.current.timerId !== undefined) {
        window.clearTimeout(scanProgressThrottleRef.current.timerId);
        scanProgressThrottleRef.current.timerId = undefined;
      }
      pendingFsChangedPathsRef.current.clear();
      unlisten?.();
      bookshelfEpochRef.current += 1;
      scanningRef.current = false;
      fsUnlisten?.();
      dropUnlisten?.();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [runScan, applyPaths, setComicsPreservingRefs]);

  const handleScanLibrary = useCallback(async () => {
    await runScan(pathsRef.current, false);
  }, [runScan]);

  const handleFullScanLibrary = useCallback(async () => {
    await runScan(pathsRef.current, false, { fullScan: true });
  }, [runScan]);

  const handleTargetedSync = useCallback(
    async (locations: string[] = [], quiet = false) => {
      await runScan(pathsRef.current, quiet, { targetLocations: locations });
    },
    [runScan],
  );

  const handleCancelScan = useCallback(async () => {
    scanCancelledRef.current = true;
    try {
      await cancelLibraryScan();
    } catch {
      // Best-effort; the scan loop also stops when the command returns.
    }
  }, []);

  const handleToggleFavorite = useCallback(
    async (comic: LibraryComic) => {
      try {
        const next = await setComicFavorite({
          databasePath: pathsRef.current.databasePath,
          comicId: comic.id,
          favorited: !comic.favorited,
        });
        if (next) {
          replaceComic(next);
        }
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [replaceComic],
  );

  const handleSaveMetadata = useCallback(
    async (
      comic: LibraryComic,
      draft: {
        name: string;
        author: string;
        tags: string;
        seriesStatus?: "auto" | "ongoing" | "completed";
        writeComicInfo?: boolean;
      },
    ) => {
      try {
        const tags = draft.tags
          .split(/[,，;；]/)
          .map((tag) => tag.trim())
          .filter(Boolean);
        const next = await updateComicMetadata({
          databasePath: pathsRef.current.databasePath,
          comicId: comic.id,
          name: draft.name.trim() || comic.name,
          author: draft.author,
          tags,
          seriesStatus:
            draft.seriesStatus === undefined
              ? undefined
              : draft.seriesStatus === "auto"
                ? ""
                : draft.seriesStatus,
          writeComicInfo: draft.writeComicInfo ?? true,
        });
        if (next) {
          replaceComic(next);
          showToastRef.current(
            draft.writeComicInfo === false
              ? "已保存元数据"
              : "已保存元数据并同步 ComicInfo.xml",
          );
        }
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [replaceComic],
  );

  const handleMarkChaptersReadUpTo = useCallback(
    async (comic: LibraryComic, chapter: LocalChapter) => {
      try {
        const next = await markChaptersReadUpTo({
          databasePath: pathsRef.current.databasePath,
          comicId: comic.id,
          chapterId: chapter.id,
        });
        if (next) {
          replaceComic(next);
        }
        setSeriesChapters((current) => {
          if (current.length === 0 || current[0]?.comicId !== comic.id) {
            return current;
          }
          const targetOrd = chapter.ordinal;
          return current.map((ch) => {
            const isTarget = ch.id === chapter.id;
            const isPrecedingSameKind =
              ch.specialKind === chapter.specialKind &&
              typeof targetOrd === "number" &&
              typeof ch.ordinal === "number" &&
              ch.ordinal <= targetOrd;
            if (isTarget || isPrecedingSameKind) {
              return {
                ...ch,
                readProgressPage: Math.max(ch.pageCount - 1, 1),
                isUpdated: false,
              };
            }
            return ch;
          });
        });
        showToastRef.current(`已标记读至「${chapter.title}」`);
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [replaceComic],
  );

  const handleDeleteMissingComics = useCallback(async () => {
    const databasePath = pathsRef.current.databasePath;
    const missing = comicsRef.current.filter(
      (comic) => comic.scanStatus === "missing" && !comic.localPath,
    );
    const missingCount = missing.length;
    if (missingCount === 0) {
      showToastRef.current("当前没有失效书目索引");
      return;
    }
    if (
      !(await confirmRef.current(
        `清理 ${missingCount} 条确认缺失的书目？\n${missing.slice(0, 5).map((book) => book.name).join("、")}${missingCount > 5 ? "…" : ""}\n\n相关进度、书签、书单关联和追更记录将一并删除，无法撤销。请先连接所有书架并重新扫描。`,
        { title: "删除缺失书目及关联记录", danger: true, confirmLabel: "确认删除" },
      ))
    ) {
      return;
    }
    try {
      if (databasePath !== pathsRef.current.databasePath) return;
      const result = await deleteMissingComics({ databasePath, expectedIds: missing.map((book) => book.id) });
      if (databasePath !== pathsRef.current.databasePath) return;
      setComicsPreservingRefs(result.comics);
      const currentSeries = seriesComicRef.current;
      if (
        currentSeries &&
        !result.comics.some((item) => item.id === currentSeries.id)
      ) {
        setSeriesComic(undefined);
      }
      setStatusMessage(
        idleStatus(result.comics.length, baselineCompletedRef.current),
      );
      showToastRef.current(
        `已清理 ${result.deleted} 条失效书目及关联记录`,
      );
    } catch (cause) {
      showToastRef.current(
        cause instanceof Error ? cause.message : String(cause),
      );
    }
  }, []);

  const loadSeriesChapters = useCallback((comic: LibraryComic) => {
    const requestId = ++chaptersRequestIdRef.current;
    if (!comic.localPath) {
      setSeriesChapters([]);
      setSeriesChaptersMessage("文件夹已不在");
      return;
    }
    const localPath = comic.localPath;
    setSeriesChapters([]);
    setSeriesChaptersMessage("加载中…");
    const pending = pendingSaveProgressRef.current ?? Promise.resolve();
    void pending
      .catch(() => undefined)
      .then(() =>
        scanLocalChapters({
          comicId: comic.id,
          comicDirectory: localPath,
          databasePath: pathsRef.current.databasePath,
          force: false,
        }),
      )
      .then((chapters) => {
        if (chaptersRequestIdRef.current !== requestId) {
          return;
        }
        setSeriesChapters(chapters);
        setSeriesChaptersMessage(chapters.length > 0 ? "" : "无章节");
      })
      .catch((cause) => {
        if (chaptersRequestIdRef.current !== requestId) {
          return;
        }
        setSeriesChapters([]);
        setSeriesChaptersMessage(
          cause instanceof Error ? cause.message : String(cause),
        );
      });
  }, []);

  const handleOpenSeries = useCallback(
    (comic: LibraryComic) => {
      setSeriesComic(comic);
      loadSeriesChapters(comic);
    },
    [loadSeriesChapters],
  );

  const handleRescan = useCallback((comic: LibraryComic) => {
    if (!comic.localPath) {
      return;
    }
    const requestId = ++chaptersRequestIdRef.current;
    setSeriesChaptersMessage("加载中…");
    void scanLocalChapters({
      comicId: comic.id,
      comicDirectory: comic.localPath,
      databasePath: pathsRef.current.databasePath,
      force: true,
    })
      .then((chapters) => {
        if (chaptersRequestIdRef.current !== requestId) {
          return;
        }
        setSeriesChapters(chapters);
        setSeriesChaptersMessage(chapters.length > 0 ? "" : "无章节");
      })
      .catch((cause) => {
        if (chaptersRequestIdRef.current !== requestId) {
          return;
        }
        setSeriesChaptersMessage(
          cause instanceof Error ? cause.message : String(cause),
        );
      });
  }, []);

  const handleReadComic = useCallback(
    (
      comic: LibraryComic,
      source: ReaderReturn,
      chapter?: LocalChapter | string,
    ) => {
      const resolvedChapterId =
        typeof chapter === "string"
          ? chapter
          : (chapter?.id ?? comic.lastReadChapterId ?? null);
      setReaderReturn(source);
      setReaderChapterId(resolvedChapterId);
      setSelectedComic(comic);
      if (source === "series") {
        setSeriesComic(comic);
      }
    },
    [],
  );

  const handleCloseReader = useCallback(() => {
    setSelectedComic(undefined);
    setReaderChapterId(null);
    const currentSeries = seriesComicRef.current;
    if (readerReturnRef.current === "series" && currentSeries) {
      loadSeriesChapters(currentSeries);
      return true;
    }
    setSeriesComic(undefined);
    return false;
  }, [loadSeriesChapters]);

  const handleReaderPrefs = useCallback(async (comic: LibraryComic) => {
    const epoch = bookshelfEpochRef.current;
    const seq = (readerPrefsSeqRef.current.get(comic.id) ?? 0) + 1;
    readerPrefsSeqRef.current.set(comic.id, seq);

    const applyPrefs = (
      current: LibraryComic,
      source: Pick<
        LibraryComic,
        | "readingDirection"
        | "fitMode"
        | "readMode"
        | "spreadOffset"
        | "imageFilter"
        | "scrollWidth"
        | "prefsCustomized"
      >,
    ): LibraryComic => ({
      ...current,
      readingDirection: source.readingDirection,
      fitMode: source.fitMode,
      readMode: source.readMode,
      spreadOffset:
        source.spreadOffset !== undefined
          ? source.spreadOffset
          : current.spreadOffset,
      imageFilter:
        source.imageFilter !== undefined
          ? source.imageFilter
          : current.imageFilter,
      scrollWidth:
        source.scrollWidth !== undefined
          ? source.scrollWidth
          : current.scrollWidth,
      prefsCustomized:
        source.prefsCustomized !== undefined
          ? source.prefsCustomized
          : current.prefsCustomized,
    });

    setComics((current) =>
      current.map((item) =>
        item.id === comic.id ? applyPrefs(item, comic) : item,
      ),
    );
    setSelectedComic((current) =>
      current && current.id === comic.id ? applyPrefs(current, comic) : current,
    );
    setSeriesComic((current) =>
      current && current.id === comic.id ? applyPrefs(current, comic) : current,
    );

    try {
      const next = await setReaderPrefs({
        databasePath: pathsRef.current.databasePath,
        comicId: comic.id,
        readingDirection: comic.readingDirection,
        fitMode: comic.fitMode,
        readMode: comic.readMode,
        spreadOffset: comic.spreadOffset,
        imageFilter: comic.imageFilter,
        scrollWidth: comic.scrollWidth,
      });
      if (
        !next ||
        epoch !== bookshelfEpochRef.current ||
        readerPrefsSeqRef.current.get(comic.id) !== seq
      ) {
        return;
      }
      setComics((current) =>
        current.map((item) =>
          item.id === next.id ? applyPrefs(item, next) : item,
        ),
      );
      setSelectedComic((current) =>
        current && current.id === next.id ? applyPrefs(current, next) : current,
      );
      setSeriesComic((current) =>
        current && current.id === next.id ? applyPrefs(current, next) : current,
      );
    } catch {
      // Preference persistence is best-effort.
    }
  }, []);

  const handleDeleteComic = useCallback(
    async (comic: LibraryComic, onDeleted?: () => void) => {
      const promptMessage = comic.localPath
        ? `删除「${comic.name}」？\n\n本地漫画文件夹/压缩包将移入系统回收站（可随时从回收站恢复）：\n${comic.localPath}\n同时清理书库索引、封面缓存与关联追更下载任务。`
        : `删除「${comic.name}」的书库索引、封面缓存与关联追更下载任务？`;
      if (!(await confirmRef.current(promptMessage))) {
        return;
      }
      const finalizeDeletion = (
        deletedDiskFiles: boolean,
        permanentlyDeleted: boolean,
        currentPaths: LibraryPaths,
      ) => {
        setComics((current) => current.filter((item) => item.id !== comic.id));
        if (seriesComicRef.current?.id === comic.id) {
          setSeriesComic(undefined);
        }
        if (selectedComicRef.current?.id === comic.id) {
          setSelectedComic(undefined);
        }
        if (typeof listCollections === "function") {
          void listCollections({ databasePath: currentPaths.databasePath })
            .then((cols) => {
              if (Array.isArray(cols)) {
                setCollections(cols);
              }
            })
            .catch(() => undefined);
        }
        onDeleted?.();
        showToastRef.current(
          deletedDiskFiles
            ? permanentlyDeleted
              ? `已永久删除「${comic.name}」并清理书库索引`
              : `已将「${comic.name}」移入系统回收站并清理书库索引`
            : `已从书库删除「${comic.name}」`,
        );
      };
      const currentPaths = pathsRef.current;
      try {
        const result = await deleteLibraryComic({
          databasePath: currentPaths.databasePath,
          comicId: comic.id,
          bookshelfRoot: currentPaths.bookshelfRoot,
          extraRoots: currentPaths.extraRoots ?? [],
          deleteFiles: true,
        });
        finalizeDeletion(Boolean(result?.deletedDiskFiles), false, currentPaths);
      } catch (cause) {
        if (isRecycleBinUnavailableError(cause)) {
          const confirmedPermanent = await confirmRef.current(
            "当前磁盘（如网络盘或移动磁盘）不支持 Windows 回收站，删除后无法恢复。是否确认直接永久删除本地漫画文件？",
            {
              title: "确认永久删除本地文件",
              confirmLabel: "确认永久删除",
              cancelLabel: "取消",
              danger: true,
            },
          );
          if (!confirmedPermanent) {
            return;
          }
          try {
            const forced = await deleteLibraryComic({
              databasePath: currentPaths.databasePath,
              comicId: comic.id,
              bookshelfRoot: currentPaths.bookshelfRoot,
              extraRoots: currentPaths.extraRoots ?? [],
              deleteFiles: true,
              forcePermanentDelete: true,
            });
            finalizeDeletion(
              Boolean(forced?.deletedDiskFiles),
              true,
              currentPaths,
            );
          } catch (forcedCause) {
            showToastRef.current(
              forcedCause instanceof Error
                ? forcedCause.message
                : String(forcedCause),
            );
          }
          return;
        }
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [],
  );

  const handlePickBookshelf = useCallback(async () => {
    try {
      const picked = await pickDirectory();
      if (!picked) {
        return;
      }
      applyPaths({
        bookshelfRoot: picked,
        databasePath: databasePathFor(picked),
        extraRoots: pathsRef.current.extraRoots ?? [],
      });
    } catch (cause) {
      showToastRef.current(
        cause instanceof Error ? cause.message : String(cause),
      );
    }
  }, [applyPaths]);

  const handleClearProgress = useCallback(
    async (comic: LibraryComic) => {
      if (!(await confirmRef.current(`清除「${comic.name}」的阅读进度？`))) {
        return;
      }
      try {
        const next = await clearReadProgress({
          databasePath: pathsRef.current.databasePath,
          comicId: comic.id,
        });
        if (next) {
          replaceComic(next);
        }
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [replaceComic],
  );

  const handleDismissComicUpdate = useCallback(
    async (comic: LibraryComic) => {
      try {
        const next = await dismissComicUpdate({
          databasePath: pathsRef.current.databasePath,
          comicId: comic.id,
        });
        if (next) {
          replaceComic(next);
        } else {
          replaceComic({ ...comic, shelfUpdateNote: null });
        }
        setSeriesChapters((current) =>
          current.length > 0 && current[0]?.comicId === comic.id
            ? current.map((ch) => (ch.isUpdated ? { ...ch, isUpdated: false } : ch))
            : current,
        );
        showToastRef.current(`已消除「${comic.name}」的更新提示`);
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [replaceComic],
  );

  const handleDismissAllUpdates = useCallback(async () => {
    const updatedCount = comicsRef.current.filter((c) =>
      Boolean(c.shelfUpdateNote?.trim()),
    ).length;
    if (updatedCount === 0) {
      showToastRef.current("当前没有待消除的更新角标");
      return;
    }
    if (
      !(await confirmRef.current(
        `消除全部 ${updatedCount} 部漫画的更新提示角标？（不会影响更新时间排序与阅读进度）`,
      ))
    ) {
      return;
    }
    try {
      const nextComics = await dismissAllComicUpdates({
        databasePath: pathsRef.current.databasePath,
      });
      setComicsPreservingRefs(nextComics);
      setSelectedComic((current) =>
        current ? { ...current, shelfUpdateNote: null } : current,
      );
      setSeriesComic((current) =>
        current ? { ...current, shelfUpdateNote: null } : current,
      );
      setSeriesChapters((current) =>
        current.map((ch) => (ch.isUpdated ? { ...ch, isUpdated: false } : ch)),
      );
      showToastRef.current(`已消除全部 ${updatedCount} 部漫画的更新角标`);
    } catch (cause) {
      showToastRef.current(
        cause instanceof Error ? cause.message : String(cause),
      );
    }
  }, []);

  const handleCheckSingleComicUpdate = useCallback(
    async (comic: LibraryComic, onRefreshRemote?: () => void) => {
      try {
        const result = await checkSingleMangaUpdate({
          libraryDatabasePath: pathsRef.current.databasePath,
          comicId: comic.id,
          location: comic.location || comic.name,
        });
        const nextAuthor =
          result.authors.length > 0 && !comic.author?.trim()
            ? result.authors.join(" / ")
            : comic.author;
        const nextStatus =
          result.finished === true
            ? "completed"
            : result.finished === false
              ? "ongoing"
              : comic.seriesStatus;
        const nextUri = result.uri || comic.sourceUri;
        if (
          nextAuthor !== comic.author ||
          nextStatus !== comic.seriesStatus ||
          nextUri !== comic.sourceUri
        ) {
          replaceComic({
            ...comic,
            author: nextAuthor,
            seriesStatus: nextStatus,
            sourceUri: nextUri,
          });
        }
        if (result.newChaptersFound > 0) {
          showToastRef.current(
            `「${comic.name}」发现 ${result.newChaptersFound} 话新章节，已自动加入后台下载`,
          );
          onRefreshRemote?.();
        } else {
          showToastRef.current(`「${comic.name}」已是最新章节`);
        }
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [replaceComic],
  );

  const handleSetComicCover = useCallback(
    async (comic: LibraryComic, sourcePath: string): Promise<boolean> => {
      try {
        const currentPaths = pathsRef.current;
        const next = await setComicCover({
          bookshelfRoot: cacheRootForPath(
            comic.localPath ?? currentPaths.bookshelfRoot,
            currentPaths,
          ),
          databasePath: currentPaths.databasePath,
          comicId: comic.id,
          sourcePath,
        });
        if (next) {
          replaceComic(next);
          showToastRef.current(`已更新「${comic.name}」封面`);
          return true;
        }
        return false;
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
        return false;
      }
    },
    [replaceComic],
  );

  const handlePickExternalCover = useCallback(
    async (comic: LibraryComic): Promise<boolean> => {
      if (typeof pickCoverImageFile !== "function") {
        return false;
      }
      try {
        const picked = await pickCoverImageFile();
        if (!picked) {
          return false;
        }
        return await handleSetComicCover(comic, picked);
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
        return false;
      }
    },
    [handleSetComicCover],
  );

  const handleSetComicCoverBytes = useCallback(
    async (comic: LibraryComic, imageBytes: number[]): Promise<boolean> => {
      if (
        typeof setComicCoverBytes !== "function" ||
        imageBytes.length === 0
      ) {
        return false;
      }
      try {
        const currentPaths = pathsRef.current;
        const next = await setComicCoverBytes({
          bookshelfRoot: cacheRootForPath(
            comic.localPath ?? currentPaths.bookshelfRoot,
            currentPaths,
          ),
          databasePath: currentPaths.databasePath,
          comicId: comic.id,
          imageBytes,
        });
        if (next) {
          replaceComic(next);
          showToastRef.current(`已从剪贴板更新「${comic.name}」封面`);
          return true;
        }
        return false;
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
        return false;
      }
    },
    [replaceComic],
  );

  const refreshCollections = useCallback((dbPath: string) => {
    if (typeof listCollections !== "function" || !dbPath) {
      return;
    }
    const epoch = bookshelfEpochRef.current;
    void Promise.resolve(listCollections({ databasePath: dbPath }))
      .then((cols) => {
        if (epoch === bookshelfEpochRef.current && Array.isArray(cols)) {
          setCollections(cols);
        }
      })
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    refreshCollections(paths.databasePath);
  }, [paths.databasePath, refreshCollections]);

  const handleCreateCollection = useCallback(
    async (name: string) => {
      if (typeof createCollection !== "function") {
        return;
      }
      try {
        const dbPath = pathsRef.current.databasePath;
        await createCollection({
          databasePath: dbPath,
          name,
        });
        refreshCollections(dbPath);
        showToastRef.current(`已创建书单「${name.trim()}」`);
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [refreshCollections],
  );

  const handleRenameCollection = useCallback(
    async (collectionId: string, name: string) => {
      const trimmed = name.trim();
      if (typeof renameCollection !== "function" || !trimmed) {
        return;
      }
      try {
        const dbPath = pathsRef.current.databasePath;
        const updated = await renameCollection({
          databasePath: dbPath,
          collectionId,
          name: trimmed,
        });
        if (updated) {
          setCollections((prev) =>
            prev.map((col) => (col.id === updated.id ? updated : col)),
          );
        } else {
          refreshCollections(dbPath);
        }
        showToastRef.current(`已重命名书单为「${trimmed}」`);
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [refreshCollections],
  );

  const handleReorderCollections = useCallback(
    async (collectionIds: string[]) => {
      if (
        typeof reorderCollections !== "function" ||
        collectionIds.length === 0
      ) {
        return;
      }
      const dbPath = pathsRef.current.databasePath;
      setCollections((prev) => {
        const map = new Map(prev.map((c) => [c.id, c]));
        const reordered: ComicCollection[] = [];
        collectionIds.forEach((id, idx) => {
          const item = map.get(id);
          if (item) {
            reordered.push({ ...item, sortOrder: idx + 1 });
            map.delete(id);
          }
        });
        for (const rest of map.values()) {
          reordered.push(rest);
        }
        return reordered;
      });
      try {
        const next = await reorderCollections({
          databasePath: dbPath,
          collectionIds,
        });
        if (Array.isArray(next)) {
          setCollections(next);
        }
      } catch (cause) {
        refreshCollections(dbPath);
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [refreshCollections],
  );

  const handleDeleteCollection = useCallback(
    async (collectionId: string) => {
      if (typeof deleteCollection !== "function") {
        return;
      }
      try {
        const dbPath = pathsRef.current.databasePath;
        await deleteCollection({
          databasePath: dbPath,
          collectionId,
        });
        setComics((current) =>
          current.map((c) =>
            c.collectionIds?.includes(collectionId)
              ? {
                  ...c,
                  collectionIds: c.collectionIds.filter(
                    (id) => id !== collectionId,
                  ),
                }
              : c,
          ),
        );
        refreshCollections(dbPath);
        showToastRef.current("已删除书单");
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [refreshCollections],
  );

  const handleUpdateCollectionComics = useCallback(
    async (collectionId: string, comicIds: string[], add: boolean) => {
      if (
        typeof updateCollectionComics !== "function" ||
        comicIds.length === 0
      ) {
        return;
      }
      try {
        const dbPath = pathsRef.current.databasePath;
        const nextComics = await updateCollectionComics({
          databasePath: dbPath,
          collectionId,
          comicIds,
          add,
        });
        if (Array.isArray(nextComics)) {
          setComicsPreservingRefs(nextComics);
        }
        refreshCollections(dbPath);
        showToastRef.current(
          add
            ? `已将 ${comicIds.length} 部漫画加入书单`
            : `已从书单移除 ${comicIds.length} 部漫画`,
        );
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [refreshCollections],
  );

  const handleBatchUpdateComics = useCallback(
    async (params: {
      comicIds: string[];
      favorited?: boolean;
      addTags?: string[];
      seriesStatus?: string;
    }) => {
      if (
        typeof batchUpdateComics !== "function" ||
        params.comicIds.length === 0
      ) {
        return;
      }
      try {
        const nextComics = await batchUpdateComics({
          databasePath: pathsRef.current.databasePath,
          comicIds: params.comicIds,
          favorited: params.favorited,
          addTags: params.addTags,
          seriesStatus: params.seriesStatus,
        });
        if (Array.isArray(nextComics)) {
          setComicsPreservingRefs(nextComics);
        }
        showToastRef.current(`已批量更新 ${params.comicIds.length} 部漫画`);
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [],
  );

  const reloadLibrary = useCallback(async () => {
    const epoch = bookshelfEpochRef.current;
    try {
      const currentPaths = pathsRef.current;
      const result = await loadLibrary(currentPaths);
      if (epoch !== bookshelfEpochRef.current) {
        return;
      }
      if (result && Array.isArray(result.comics)) {
        const merged = mergeComicsPreservingRefs(comicsRef.current, result.comics);
        setComics(merged);
        setSeriesComic(
          (current) => matchUpdatedComic(merged, current) ?? current,
        );
        setSelectedComic(
          (current) => matchUpdatedComic(merged, current) ?? current,
        );
        setStatusMessage(
          idleStatus(merged.length, Boolean(result.baselineCompleted)),
        );
      }
      if (typeof listCollections === "function") {
        const cols = await listCollections({
          databasePath: currentPaths.databasePath,
        });
        if (epoch !== bookshelfEpochRef.current) {
          return;
        }
        if (Array.isArray(cols)) {
          setCollections(cols);
        }
      }
    } catch {
      // Ignore transient load error
    }
  }, []);

  const handlePackComicToCbz = useCallback(
    async (comic: LibraryComic) => {
      if (!comic.localPath || typeof packLooseChaptersToCbz !== "function") {
        return;
      }
      const accepted = await confirmRef.current(
        `将「${comic.name}」的散图章节无损打包为 .cbz（内嵌 ComicInfo.xml）？\n\n打包校验通过后，原散图章节文件夹将安全移入系统回收站。`,
      );
      if (!accepted) {
        return;
      }
      try {
        const currentPaths = pathsRef.current;
        const report = await packLooseChaptersToCbz({
          bookshelfRoot: currentPaths.bookshelfRoot,
          databasePath: currentPaths.databasePath,
          extraRoots: currentPaths.extraRoots ?? [],
          comicId: comic.id,
        });
        const skippedPart = (report.skippedActiveChapters > 0
          ? `（跳过 ${report.skippedActiveChapters} 个活跃下载章节）` : "") +
          (report.skippedMixedChapters ? `（跳过 ${report.skippedMixedChapters} 个含附件或子目录的章节）` : "");
        if (report.packedChapters > 0) {
          showToastRef.current(
            `已将「${comic.name}」的 ${report.packedChapters} 个章节打包为 .cbz${skippedPart}`,
          );
          handleRescan(comic);
          await reloadLibrary();
        } else if (skippedPart) {
          showToastRef.current(
            `「${comic.name}」暂无空闲散图章节可打包${skippedPart}`,
          );
        } else {
          showToastRef.current(`「${comic.name}」暂无需打包的散图章节`);
        }
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [handleRescan, reloadLibrary],
  );

  const handleSlimComicToWebp = useCallback(
    async (comic: LibraryComic, mangaConDatabasePath?: string) => {
      if (!comic.localPath || typeof slimComicsToWebpCbz !== "function") {
        return;
      }
      const accepted = await confirmRef.current(
        `将「${comic.name}」中适合的 PNG/BMP 页面转为 WebP .cbz？\n\n像素校验通过且整章变小后，原位替换已有 CBZ，或将原散图目录移入回收站。跳过含附件的目录，高位深和动画图片保留原格式。请先备份原件。`,
      );
      if (!accepted) {
        return;
      }
      const currentPaths = pathsRef.current;
      const runSlim = (forcePermanentDelete: boolean) =>
        slimComicsToWebpCbz(
          [comic.id],
          currentPaths.bookshelfRoot,
          currentPaths.extraRoots ?? [],
          forcePermanentDelete,
          currentPaths.databasePath,
          mangaConDatabasePath,
        );
      try {
        let report: WebpSlimReport;
        try {
          report = await runSlim(false);
        } catch (cause) {
          if (isRecycleBinUnavailableError(cause)) {
            const confirmPermanent = await confirmRef.current(
              `当前磁盘不支持 Windows 回收站。继续处理「${comic.name}」剩余章节时将优先尝试回收，仅在回收站不可用时永久删除已验证的原散图。无法撤销，确认继续？`,
              {
                title: "确认永久删除旧章节文件",
                confirmLabel: "确认永久删除",
                cancelLabel: "取消",
                danger: true,
              },
            );
            if (!confirmPermanent) {
              handleRescan(comic);
              await reloadLibrary();
              return;
            }
            report = await runSlim(true);
          } else {
            throw cause;
          }
        }
        const savedMb = (report.savedBytes / (1024 * 1024)).toFixed(1);
        const details = `跳过 ${report.skippedChapters} 话${report.skippedMixedChapters ? `（含附件或子目录 ${report.skippedMixedChapters} 话）` : ""}，失败 ${report.failedChapters} 话`;
        if (report.convertedChapters > 0) {
          showToastRef.current(
            `「${comic.name}」已完成 ${report.convertedChapters} 话 WebP 无损瘦身，节省 ${savedMb} MB，${details}`,
          );
          handleRescan(comic);
          await reloadLibrary();
        } else {
          showToastRef.current(
            `「${comic.name}」本次没有转换章节，${details}`,
          );
        }
      } catch (cause) {
        showToastRef.current(
          cause instanceof Error ? cause.message : String(cause),
        );
      }
    },
    [handleRescan, reloadLibrary],
  );

  return {
    paths,
    libraryReady,
    remoteProgress,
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
    replaceComic,
    reloadLibrary,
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
  };
}
