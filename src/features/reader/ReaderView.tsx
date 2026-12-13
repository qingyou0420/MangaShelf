import { ChevronLeft } from "lucide-react";
import "../../styles/reader.css";
import { Select } from "../../components/Select";
import { ConfirmDialog } from "../../components/ConfirmDialog";
import { convertFileSrc } from "@tauri-apps/api/core";
import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
} from "react";
import {
  listChapterPageMetas,
  listChapterPages,
  listenExtractProgress,
  scanLocalChapters,
  toAssetUrl,
} from "../../lib/api";
import {
  loadImageFilterPreset,
  loadReaderDefaults,
  saveImageFilterPreset,
} from "../../lib/defaults";
import {
  loadSeriesChapterSortDesc,
  resolveUpdatedChapterIds,
  saveSeriesChapterSortDesc,
  sortSeriesChapters,
} from "../../lib/chapters";
import { ReaderBookmarkModal } from "./ReaderBookmarkModal";
import { ReaderChapterDrawer } from "./ReaderChapterDrawer";
import { ReaderFooterScrubber } from "./ReaderFooterScrubber";
import { ReaderHelpDialog } from "./ReaderHelpDialog";
import { ReaderMoreMenu } from "./ReaderMoreMenu";
import { ReaderThumbnailModal } from "./ReaderThumbnailModal";
import {
  AUTO_PLAY_SPEEDS,
  DEFAULT_ESTIMATED_PAGE_HEIGHT,
  buildScrollOffsets,
  computeInitialLandscapePages,
  computeVirtualWindow,
  estimatePageHeight,
  findPageIndexAtOffset,
  parseScrollWidthPref,
  resolveInitialComicReaderPrefs,
  resolveScrollColumnWidth,
  scrollWidthPresetToNumber,
  type AutoPlaySpeed,
  type ScrollWidth,
} from "./scrollVirtualizer";
import {
  alignSpreadIndex as alignSpreadIndexPure,
  computeLastSpreadStart,
  computeNextSpreadIndex,
  formatReaderPageLabel,
  getAdjacentChapter,
  isSoloSpreadPage as isSoloSpreadPagePure,
} from "./spreadLayout";
import { useReaderFullscreen } from "./useReaderFullscreen";
import { useReaderHotkeys } from "./useReaderHotkeys";
import { clampPanOffset, useReaderZoomPan } from "./useReaderZoomPan";
import { useReadingTelemetry } from "./useReadingTelemetry";
import type {
  ChapterPageMeta,
  ExtractProgress,
  FitMode,
  ImageFilterPreset,
  LibraryComic,
  LocalChapter,
  PageBookmark,
  ReadMode,
  ReadingDirection,
} from "../../lib/types";

export { clampPanOffset };
export type { AutoPlaySpeed, ScrollWidth };

export interface ReaderService {
  scanChapters: (
    comicId: string,
    comicDirectory: string,
    force?: boolean,
  ) => Promise<LocalChapter[]>;
  listPages: (chapterPath: string) => Promise<string[]>;
  listPageMetas?: (chapterPath: string) => Promise<ChapterPageMeta[]>;
  peekFirstPage?: (chapterPath: string) => Promise<string | undefined>;
  getPageThumbnails?: (pagePaths: string[]) => Promise<string[]>;
  listBookmarks?: (comicId: string) => Promise<PageBookmark[]>;
  toggleBookmark?: (params: {
    comicId: string;
    chapterId: string;
    chapterTitle: string;
    pageIndex: number;
  }) => Promise<PageBookmark[]>;
  saveProgress?: (
    comicId: string,
    chapterId: string,
    page: number,
  ) => Promise<void>;
  recordTelemetry?: (
    comicId: string,
    chapterId: string,
    newlyReadPages: number,
    durationSeconds: number,
  ) => Promise<void> | void;
}

interface ReaderViewProps {
  comic?: LibraryComic;
  service?: ReaderService;
  toImageSrc?: (path: string) => string;
  onBack?: () => void;
  onComicChange?: (comic: LibraryComic) => void;
  onToggleFavorite?: (comic: LibraryComic) => void;
  initialChapterId?: string | null;
  remoteProgress?: { comicId: string; chapterId: string; pageIndex: number };
}

interface LoadedChapter {
  requestId: number;
  saveProgress: ReaderService["saveProgress"];
  comicId: string;
  chapter: LocalChapter;
  pages: string[];
  pageMetas: ChapterPageMeta[];
  pageIndex: number;
}

const noPages: string[] = [];
const noPageMetas: ChapterPageMeta[] = [];

const defaultToImageSrc = (path: string): string =>
  typeof toAssetUrl === "function" ? toAssetUrl(path) : convertFileSrc(path);

const defaultReaderService: ReaderService = {
  scanChapters: (comicId, comicDirectory, force) =>
    scanLocalChapters({
      comicId,
      comicDirectory,
      force,
    }),
  listPages: (chapterPath) =>
    listChapterPages({
      chapterPath,
    }),
  listPageMetas: (chapterPath) => {
    if (typeof listChapterPageMetas === "function") {
      return listChapterPageMetas({ chapterPath });
    }
    return listChapterPages({ chapterPath }).then((pages) =>
      pages.map((src) => ({ src })),
    );
  },
};

type PendingPage = "resume" | "start" | "end" | number;

const SCROLL_WIDTH_KEY = "manga-library.scroll-width.v1";
const SCROLL_SEAMLESS_KEY = "manga-library.scroll-seamless.v1";
const SPREAD_COVER_KEY = "manga-library.spread-cover.v1";
const AUTO_PLAY_SPEED_KEY = "manga-library.auto-play-speed.v1";
const BASE_AUTO_SCROLL_PX_PER_SEC = 75;

function loadSpreadCover(): boolean {
  try {
    return window.localStorage.getItem(SPREAD_COVER_KEY) !== "0";
  } catch {
    return true;
  }
}

function saveSpreadCover(enabled: boolean): void {
  try {
    window.localStorage.setItem(SPREAD_COVER_KEY, enabled ? "1" : "0");
  } catch {
    // Ignore storage errors
  }
}

function loadAutoPlaySpeed(): AutoPlaySpeed {
  try {
    const raw = Number(window.localStorage.getItem(AUTO_PLAY_SPEED_KEY));
    if (raw === 1.5 || raw === 2 || raw === 3) {
      return raw;
    }
    return 1;
  } catch {
    return 1;
  }
}

function saveAutoPlaySpeed(speed: AutoPlaySpeed): AutoPlaySpeed {
  try {
    window.localStorage.setItem(AUTO_PLAY_SPEED_KEY, String(speed));
  } catch {
    // Ignore storage errors
  }
  return speed;
}

function loadScrollWidth(): ScrollWidth {
  try {
    const raw = window.localStorage.getItem(SCROLL_WIDTH_KEY);
    if (raw === "narrow" || raw === "wide" || raw === "full") {
      return raw;
    }
    return "normal";
  } catch {
    return "normal";
  }
}

function saveScrollWidth(width: ScrollWidth): void {
  try {
    window.localStorage.setItem(SCROLL_WIDTH_KEY, width);
  } catch {
    // Ignore storage errors
  }
}

function loadScrollSeamless(): boolean {
  try {
    return window.localStorage.getItem(SCROLL_SEAMLESS_KEY) !== "0";
  } catch {
    return true;
  }
}

function saveScrollSeamless(seamless: boolean): void {
  try {
    window.localStorage.setItem(SCROLL_SEAMLESS_KEY, seamless ? "1" : "0");
  } catch {
    // Ignore storage errors
  }
}

export const ReaderView = memo(function ReaderView({
  comic,
  service = defaultReaderService,
  toImageSrc = defaultToImageSrc,
  onBack,
  onComicChange,
  onToggleFavorite,
  initialChapterId,
  remoteProgress,
}: ReaderViewProps) {
  const initialPrefs = useMemo(
    () =>
      resolveInitialComicReaderPrefs(
        comic,
        loadReaderDefaults(),
        loadImageFilterPreset(),
        loadScrollWidth(),
      ),
    // Initial state snapshot on mount only; subsequent updates are handled by effect below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  const [chapters, setChapters] = useState<LocalChapter[]>([]);
  const [request, setRequest] = useState<{
    id: number;
    chapter: LocalChapter;
    fromRemote?: boolean;
  }>();
  const selectedChapter = request?.chapter;
  const requestIdRef = useRef(0);
  const [loaded, setLoaded] = useState<LoadedChapter>();
  const loadedRef = useRef<LoadedChapter | undefined>(undefined);
  const savedRef = useRef<LoadedChapter | undefined>(undefined);
  const [resolvedProgress, setResolvedProgress] = useState<typeof remoteProgress>();
  const remoteChapter = remoteProgress && remoteProgress !== resolvedProgress &&
    remoteProgress.comicId === comic?.id
    ? chapters.find((ch) => ch.id === remoteProgress.chapterId)
    : undefined;
  const conflictRef = useRef(false);
  conflictRef.current = !!remoteChapter;
  const position = loaded && loaded.comicId === comic?.id && loaded.requestId === request?.id
    ? loaded
    : undefined;
  const pages = position?.pages ?? noPages;
  const pageMetas = position?.pageMetas ?? noPageMetas;
  const pageIndex = position?.pageIndex ?? 0;
  const [readerMessage, setReaderMessage] = useState("从书库打开漫画");
  const [chaptersOpen, setChaptersOpen] = useState(false);
  const [chapterSortDesc, setChapterSortDesc] = useState<boolean>(
    loadSeriesChapterSortDesc,
  );
  const [moreOpen, setMoreOpen] = useState(false);
  const [helpOpen, setHelpOpen] = useState(false);
  const [gridOpen, setGridOpen] = useState(false);
  const [bookmarkModalOpen, setBookmarkModalOpen] = useState(false);
  const [bookmarks, setBookmarks] = useState<PageBookmark[]>([]);
  const [imageFilter, setImageFilter] = useState<ImageFilterPreset>(
    initialPrefs.imageFilter,
  );
  const [overscrollHint, setOverscrollHint] = useState<string | null>(null);
  const [nextChapterPreview, setNextChapterPreview] = useState<string>();
  const [chromeVisible, setChromeVisible] = useState(true);
  const [imageFailed, setImageFailed] = useState(false);
  const [failedScrollPages, setFailedScrollPages] = useState<Set<number>>(
    () => new Set(),
  );
  const [pageReloadKeys, setPageReloadKeys] = useState<Record<number, number>>(
    {},
  );
  const [pageThumbs, setPageThumbs] = useState<string[]>([]);
  const [reloadKey, setReloadKey] = useState(0);
  const [extractProgress, setExtractProgress] = useState<ExtractProgress>();
  const [direction, setDirection] = useState<ReadingDirection>(
    initialPrefs.direction,
  );
  const [fitMode, setFitMode] = useState<FitMode>(initialPrefs.fitMode);
  const [readMode, setReadMode] = useState<ReadMode>(initialPrefs.readMode);
  const [spreadCover, setSpreadCover] = useState<boolean>(loadSpreadCover);
  const [spreadOffset, setSpreadOffset] = useState(initialPrefs.spreadOffset);
  const [primaryImageReady, setPrimaryImageReady] = useState(false);
  const [landscapePages, setLandscapePages] = useState<Set<number>>(() => new Set());
  const [scrollWidth, setScrollWidth] = useState<ScrollWidth>(
    initialPrefs.scrollWidth,
  );
  const [scrollCustomWidthPct, setScrollCustomWidthPct] = useState<number | null>(
    initialPrefs.scrollCustomWidthPct,
  );
  const [scrollSeamless, setScrollSeamless] = useState<boolean>(loadScrollSeamless);
  const [autoPlay, setAutoPlay] = useState(false);
  const [autoPlaySpeed, setAutoPlaySpeed] = useState<AutoPlaySpeed>(
    loadAutoPlaySpeed,
  );
  const [scrubberTouched, setScrubberTouched] = useState(false);
  const [stageWidthState, setStageWidthState] = useState(0);
  const [scrollViewport, setScrollViewport] = useState<{
    scrollTop: number;
    viewportHeight: number;
  }>({ scrollTop: 0, viewportHeight: 0 });
  const lastPageTurnClickAtRef = useRef(0);
  const chromeToggleTimerRef = useRef<number | undefined>(undefined);
  const wheelLockTimerRef = useRef<number | undefined>(undefined);
  const handleWheelRef = useRef<(event: globalThis.WheelEvent) => void>(() => {});
  const readingOrderChapters = useMemo(
    () => sortSeriesChapters(chapters, false),
    [chapters],
  );
  const serviceRef = useRef(service);
  const resumeChapterIdRef = useRef<string | null>(
    initialChapterId ?? comic?.lastReadChapterId ?? null,
  );
  const restoredRef = useRef(false);
  const pendingPageRef = useRef<PendingPage>("resume");
  const hideTimerRef = useRef<number | undefined>(undefined);
  const hoveringChromeRef = useRef(false);
  const pageIndexRef = useRef(0);
  const pagesRef = useRef<string[]>([]);
  const pageMetasRef = useRef<ChapterPageMeta[]>([]);
  const chaptersRef = useRef<LocalChapter[]>([]);
  const readingOrderRef = useRef<LocalChapter[]>([]);
  const selectedRef = useRef<LocalChapter | undefined>(undefined);
  const chapterLoadingRef = useRef(false);
  const chromeRef = useRef(true);
  const directionRef = useRef(direction);
  const fitModeRef = useRef(fitMode);
  const readModeRef = useRef(readMode);
  const spreadCoverRef = useRef(spreadCover);
  const spreadOffsetRef = useRef(spreadOffset);
  const imageFilterRef = useRef(imageFilter);
  const scrollWidthRef = useRef(scrollWidth);
  const scrollCustomWidthPctRef = useRef(scrollCustomWidthPct);
  const scrollSeamlessRef = useRef(scrollSeamless);
  const landscapePagesRef = useRef(landscapePages);
  const prevComicIdRef = useRef(comic?.id);
  const wheelLockRef = useRef(false);
  const stageRef = useRef<HTMLDivElement>(null);
  const moreRef = useRef<HTMLDivElement>(null);
  const scrollTargetRef = useRef<"start" | "end" | number | null>(null);
  const seekLockUntilRef = useRef<number>(0);
  const seekLockTargetTopRef = useRef<number | null>(null);
  const flushTelemetryRef = useRef<() => void>(() => undefined);
  const heightsRef = useRef<Map<number, number>>(new Map());
  const measuredScrollPagesRef = useRef<Set<number>>(new Set());
  const estimatedHeightsRef = useRef<number[]>([]);
  const offsetsRef = useRef<number[]>([0]);
  const virtualScrollTopRef = useRef<number>(0);
  const columnWidthRef = useRef<number>(920);
  const heightRafRef = useRef<number>(0);
  const scrollRafRef = useRef<number>(0);
  const stageWidthRef = useRef<number>(0);
  const itemResizeObserverRef = useRef<ResizeObserver | null>(null);
  const observedScrollElementsRef = useRef<Map<number, HTMLElement>>(new Map());
  const thumbsRequestedForRef = useRef<string>("");
  const overscrollAccumRef = useRef<number>(0);
  const overscrollTimerRef = useRef<number | undefined>(undefined);
  const clearPendingChromeToggle = useCallback(() => {
    if (chromeToggleTimerRef.current !== undefined) {
      window.clearTimeout(chromeToggleTimerRef.current);
      chromeToggleTimerRef.current = undefined;
    }
  }, []);
  const {
    zoomScale,
    zoomScaleRef,
    zoomStyle,
    resetZoom,
    applyAnchoredZoom,
    consumeSuppressedClick,
    handleStageDoubleClick,
    handleStageMouseDown,
    handleStageMouseMove,
    handleStageMouseUp,
  } = useReaderZoomPan({
    stageRef,
    pageIndex,
    chapterId: selectedChapter?.id,
    readMode,
    lastPageTurnClickAtRef,
    onCancelPendingChromeToggle: clearPendingChromeToggle,
  });
  const [heightTick, setHeightTick] = useState(0);
  const [scrollJumpSeq, setScrollJumpSeq] = useState(0);
  const requestScrollTarget = useCallback(
    (target: "start" | "end" | number) => {
      scrollTargetRef.current = target;
      setScrollJumpSeq((seq) => seq + 1);
    },
    [],
  );
  serviceRef.current = service;
  pageIndexRef.current = pageIndex;
  pagesRef.current = pages;
  pageMetasRef.current = pageMetas;
  chaptersRef.current = chapters;
  readingOrderRef.current = readingOrderChapters;
  selectedRef.current = selectedChapter;
  chromeRef.current = chromeVisible;
  directionRef.current = direction;
  fitModeRef.current = fitMode;
  readModeRef.current = readMode;
  spreadCoverRef.current = spreadCover;
  spreadOffsetRef.current = spreadOffset;
  imageFilterRef.current = imageFilter;
  scrollWidthRef.current = scrollWidth;
  scrollCustomWidthPctRef.current = scrollCustomWidthPct;
  scrollSeamlessRef.current = scrollSeamless;
  landscapePagesRef.current = landscapePages;

  function setPageIndex(index: number) {
    const current = loadedRef.current;
    if (!current || !current.pages.length) return;
    const next = Math.min(current.pages.length - 1, Math.max(0, index));
    pageIndexRef.current = next;
    if (next !== current.pageIndex) {
      loadedRef.current = { ...current, pageIndex: next };
      setLoaded(loadedRef.current);
    }
  }

  const savePosition = useCallback((current: LoadedChapter | undefined, updateList = false) => {
    const save = current?.saveProgress;
    if (!current || !save || conflictRef.current ||
        savedRef.current === current || !current.pages.length) return;
    const { comicId, chapter, pageIndex } = current;
    savedRef.current = current;
    if (updateList) {
      setChapters((entries) => entries.map((entry) => {
        if (entry.id === chapter.id) {
          const readProgressPage = current.pages.length === 1 ? 1 : pageIndex;
          return { ...entry, readProgressPage, isUpdated: false };
        }
        if (entry.isUpdated && typeof entry.ordinal === "number" &&
            typeof chapter.ordinal === "number" && entry.ordinal <= chapter.ordinal) {
          return { ...entry, isUpdated: false };
        }
        return entry;
      }));
    }
    void Promise.resolve(save(comicId, chapter.id, pageIndex)).catch(() => {
      if (savedRef.current === current) savedRef.current = undefined;
    });
  }, []);

  const clearPosition = useCallback(() => {
    requestIdRef.current += 1;
    loadedRef.current = undefined;
    savedRef.current = undefined;
    pagesRef.current = noPages;
    pageMetasRef.current = noPageMetas;
    pageIndexRef.current = 0;
    setLoaded(undefined);
  }, []);

  const scrollGap = scrollSeamless ? 0 : 14;
  const scrollColumnWidth = resolveScrollColumnWidth(
    stageWidthState,
    scrollWidth,
    scrollCustomWidthPct,
    fitMode,
  );
  columnWidthRef.current = scrollColumnWidth;

  const estimatedScrollHeights = useMemo(
    () =>
      pages.map((_, idx) =>
        estimatePageHeight(
          pageMetas[idx],
          scrollColumnWidth,
          fitMode,
          scrollViewport.viewportHeight,
        ),
      ),
    [pages, pageMetas, scrollColumnWidth, fitMode, scrollViewport.viewportHeight],
  );
  estimatedHeightsRef.current = estimatedScrollHeights;

  const scrollOffsets = useMemo(() => {
    void heightTick;
    return buildScrollOffsets(
      pages.length,
      estimatedScrollHeights,
      heightsRef.current,
      scrollGap,
    );
  }, [pages.length, estimatedScrollHeights, scrollGap, heightTick]);
  offsetsRef.current = scrollOffsets;

  const virtualWindow = useMemo(
    () =>
      readMode === "scroll"
        ? computeVirtualWindow(
            scrollOffsets,
            scrollViewport.scrollTop,
            scrollViewport.viewportHeight,
            scrollGap,
            pageIndex,
          )
        : null,
    [
      readMode,
      scrollOffsets,
      scrollViewport.scrollTop,
      scrollViewport.viewportHeight,
      scrollGap,
      pageIndex,
    ],
  );

  useEffect(() => {
    const comicChanged = prevComicIdRef.current !== comic?.id;
    prevComicIdRef.current = comic?.id;
    const hasSavedPrefs = Boolean(comic?.prefsCustomized || comic?.lastReadAt);

    if (comicChanged) {
      const resolved = resolveInitialComicReaderPrefs(
        comic,
        loadReaderDefaults(),
        loadImageFilterPreset(),
        loadScrollWidth(),
      );
      setDirection(resolved.direction);
      setFitMode(resolved.fitMode);
      setReadMode(resolved.readMode);
      setSpreadOffset(resolved.spreadOffset);
      setImageFilter(resolved.imageFilter);
      setScrollWidth(resolved.scrollWidth);
      setScrollCustomWidthPct(resolved.scrollCustomWidthPct);
      return;
    }

    if (!hasSavedPrefs || !comic) {
      return;
    }
    setDirection(comic.readingDirection ?? "ltr");
    setFitMode(comic.fitMode ?? "contain");
    setReadMode(comic.readMode ?? "page");
    if (comic.spreadOffset !== undefined) {
      setSpreadOffset(Boolean(comic.spreadOffset));
    }
    if (
      comic.imageFilter === "none" ||
      comic.imageFilter === "warm" ||
      comic.imageFilter === "contrast"
    ) {
      setImageFilter(comic.imageFilter);
    }
    if (typeof comic.scrollWidth === "number" && comic.scrollWidth > 0) {
      const parsed = parseScrollWidthPref(
        comic.scrollWidth,
        scrollWidthRef.current,
      );
      setScrollWidth(parsed.preset);
      setScrollCustomWidthPct(parsed.customPct);
    }
  }, [
    comic?.id,
    comic?.prefsCustomized,
    comic?.lastReadAt,
    comic?.readingDirection,
    comic?.fitMode,
    comic?.readMode,
    comic?.spreadOffset,
    comic?.imageFilter,
    comic?.scrollWidth,
  ]);

  useEffect(() => {
    if (!moreOpen) {
      return;
    }
    function handleOutside(event: globalThis.MouseEvent) {
      if (!moreRef.current?.contains(event.target as Node)) {
        setMoreOpen(false);
      }
    }
    window.addEventListener("mousedown", handleOutside);
    return () => window.removeEventListener("mousedown", handleOutside);
  }, [moreOpen]);

  useEffect(() => {
    let cancelled = false;
    restoredRef.current = false;
    pendingPageRef.current = "resume";
    resumeChapterIdRef.current =
      initialChapterId ?? comic?.lastReadChapterId ?? null;
    setChapters([]);
    chapterLoadingRef.current = Boolean(comic?.localPath);
    selectedRef.current = undefined;
    clearPosition();
    setRequest(undefined);
    setImageFailed(false);
    setBookmarkModalOpen(false);

    if (!comic?.localPath) {
      setBookmarks([]);
      setReaderMessage("从书库打开漫画");
      return;
    }

    if (serviceRef.current.listBookmarks) {
      void Promise.resolve(serviceRef.current.listBookmarks(comic.id))
        .then((items) => {
          if (!cancelled && Array.isArray(items)) {
            setBookmarks(items);
          }
        })
        .catch(() => undefined);
    } else {
      setBookmarks([]);
    }

    const comicId = comic.id;
    const localPath = comic.localPath;
    setReaderMessage("加载中…");
    void serviceRef.current
      .scanChapters(comicId, localPath, false)
      .then((nextChapters) => {
        if (cancelled) {
          return;
        }
        setChapters(nextChapters);
        const resumeId = resumeChapterIdRef.current;
        const restored =
          nextChapters.find((chapter) => chapter.id === resumeId) ??
          nextChapters.find((chapter) => chapter.readProgressPage > 0) ??
          nextChapters[0];
        chapterLoadingRef.current = Boolean(restored);
        selectedRef.current = restored;
        if (restored) setRequest({ id: requestIdRef.current, chapter: restored });
        setReaderMessage(nextChapters.length > 0 ? "" : "无章节");
      })
      .catch((cause) => {
        if (!cancelled) {
          chapterLoadingRef.current = false;
          setReaderMessage(cause instanceof Error ? cause.message : String(cause));
        }
      });

    return () => {
      cancelled = true;
      savePosition(loadedRef.current);
    };
  }, [comic?.id, comic?.localPath, initialChapterId, clearPosition, savePosition]);

  useEffect(() => {
    let cancelled = false;
    const comicId = comic?.id;
    const chapterId = selectedChapter?.id;
    const chapterPath = selectedChapter?.path;
    const resumePage = selectedChapter?.readProgressPage ?? 0;
    if (!comicId || !request || !chapterId || !chapterPath || request.id !== requestIdRef.current) {
      chapterLoadingRef.current = false;
      return;
    }

    chapterLoadingRef.current = true;
    const needsExtract = /\.(rar|cbr|7z|cb7)$/i.test(chapterPath);
    setReaderMessage(needsExtract ? "正在解压…" : "加载中…");
    setImageFailed(false);
    setFailedScrollPages(new Set());
    setPageReloadKeys({});
    setPageThumbs([]);
    setScrubberTouched(false);
    thumbsRequestedForRef.current = "";

    const loadMetas = async (): Promise<ChapterPageMeta[]> => {
      const svc = serviceRef.current;
      if (typeof svc.listPageMetas === "function") {
        try {
          const metas = await svc.listPageMetas(chapterPath);
          if (Array.isArray(metas)) {
            return metas;
          }
        } catch {
          // Fall back to legacy listPages if listPageMetas is unavailable
        }
      }
      const rawPages = await svc.listPages(chapterPath);
      return Array.isArray(rawPages) ? rawPages.map((src) => ({ src })) : [];
    };

    void loadMetas()
      .then((nextMetas) => {
        if (cancelled || request.id !== requestIdRef.current) {
          return;
        }
        const nextPages = nextMetas.map((meta) => meta.src);
        const initialLandscape = computeInitialLandscapePages(nextMetas);
        pagesRef.current = nextPages;
        pageMetasRef.current = nextMetas;
        landscapePagesRef.current = initialLandscape;
        heightsRef.current = new Map();
        measuredScrollPagesRef.current = new Set();

        setLandscapePages(initialLandscape);

        const pending = pendingPageRef.current;
        let nextIndex = pageIndexRef.current;
        if (typeof pending === "number") {
          nextIndex = alignSpreadIndex(
            Math.min(Math.max(0, pending), Math.max(nextPages.length - 1, 0)),
            nextPages.length,
          );
        } else if (pending === "end") {
          nextIndex = lastSpreadStart(nextPages.length);
        } else if (pending === "start") {
          nextIndex = 0;
        } else if (!restoredRef.current) {
          nextIndex = alignSpreadIndex(
            Math.min(Math.max(0, resumePage), Math.max(nextPages.length - 1, 0)),
            nextPages.length,
          );
        }
        pageIndexRef.current = nextIndex;
        loadedRef.current = {
          requestId: request.id,
          saveProgress: serviceRef.current.saveProgress,
          comicId,
          chapter: request.chapter,
          pages: nextPages,
          pageMetas: nextMetas,
          pageIndex: nextIndex,
        };
        if (request.fromRemote) savedRef.current = loadedRef.current;
        setLoaded(loadedRef.current);
        requestScrollTarget(
          pending === "end"
            ? "end"
            : pending === "start" || nextIndex === 0
              ? "start"
              : nextIndex,
        );
        restoredRef.current = true;
        pendingPageRef.current = "resume";
        chapterLoadingRef.current = false;
        setExtractProgress(undefined);
        setReaderMessage(nextPages.length === 0 ? "无图片" : "");
      })
      .catch((cause) => {
        if (!cancelled && request.id === requestIdRef.current) {
          chapterLoadingRef.current = false;
          setExtractProgress(undefined);
          setReaderMessage(cause instanceof Error ? cause.message : String(cause));
        }
      });

    return () => {
      cancelled = true;
    };
  }, [comic?.id, request]);

  // Lazily request 220px page micro-thumbnails only when thumbnail grid or scrubber hover is active
  const hasThumbnailService = typeof service.getPageThumbnails === "function";
  const wantsThumbs = gridOpen || scrubberTouched;
  const handleRequestThumbnails = useCallback(() => {
    setScrubberTouched(true);
  }, []);
  useEffect(() => {
    if (!wantsThumbs || pages.length === 0) {
      return;
    }
    const fetchThumbs = serviceRef.current.getPageThumbnails;
    if (!fetchThumbs) {
      return;
    }
    const key = `${selectedChapter?.id ?? ""}::${pages.length}`;
    if (thumbsRequestedForRef.current === key) {
      return;
    }
    thumbsRequestedForRef.current = key;
    let cancelled = false;
    void fetchThumbs(pages)
      .then((thumbs) => {
        if (!cancelled && Array.isArray(thumbs) && thumbs.length === pages.length) {
          setPageThumbs(thumbs);
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [wantsThumbs, pages, selectedChapter?.id]);

  // Defer background preload <img> until the active primary page finishes loading
  useEffect(() => {
    setPrimaryImageReady(false);
  }, [selectedChapter?.id, pageIndex, readMode, reloadKey]);

  // Invalidate cached scroll heights when stage width or layout mode changes and re-anchor position
  useEffect(() => {
    heightsRef.current = new Map();
    measuredScrollPagesRef.current = new Set();
    setHeightTick((t) => t + 1);
    if (readModeRef.current === "scroll" && pagesRef.current.length > 0) {
      seekLockUntilRef.current = Date.now() + 250;
      requestScrollTarget(
        pageIndexRef.current === 0 ? "start" : pageIndexRef.current,
      );
    }
  }, [fitMode, scrollWidth, scrollCustomWidthPct, scrollSeamless, requestScrollTarget]);

  const recordMeasuredScrollHeight = useCallback(
    (index: number, rawHeight: number) => {
      const height = Math.round(rawHeight);
      if (height <= 0 || index < 0 || index >= pagesRef.current.length) {
        return;
      }
      const prevHeight =
        heightsRef.current.get(index) ??
        estimatedHeightsRef.current[index] ??
        DEFAULT_ESTIMATED_PAGE_HEIGHT;
      const delta = height - prevHeight;
      const wasMeasured = measuredScrollPagesRef.current.has(index);
      measuredScrollPagesRef.current.add(index);
      if (wasMeasured && Math.abs(delta) < 1 && heightsRef.current.get(index) === height) {
        return;
      }
      const itemTop = offsetsRef.current[index] ?? 0;
      heightsRef.current.set(index, height);
      const gap = scrollSeamlessRef.current ? 0 : 14;
      offsetsRef.current = buildScrollOffsets(
        pagesRef.current.length,
        estimatedHeightsRef.current,
        heightsRef.current,
        gap,
      );
      const stage = stageRef.current;
      if (
        stage &&
        readModeRef.current === "scroll" &&
        scrollTargetRef.current === null &&
        stage.scrollTop > 0 &&
        itemTop < stage.scrollTop &&
        Math.abs(delta) >= 1
      ) {
        const nextScrollTop = Math.max(0, stage.scrollTop + delta);
        stage.scrollTop = nextScrollTop;
        virtualScrollTopRef.current = nextScrollTop;
        setScrollViewport((prev) => ({
          ...prev,
          scrollTop: nextScrollTop,
        }));
      }
      scheduleHeightTick();
    },
    [],
  );

  useEffect(() => {
    if (readMode !== "scroll") {
      return;
    }
    const stage = stageRef.current;
    if (!stage) {
      return;
    }
    const initialW = stage.clientWidth;
    const initialH = stage.clientHeight;
    stageWidthRef.current = initialW;
    if (initialW > 0) {
      setStageWidthState(initialW);
    }
    setScrollViewport((prev) =>
      prev.viewportHeight === initialH
        ? prev
        : { ...prev, viewportHeight: initialH },
    );

    if (typeof ResizeObserver === "undefined") {
      return;
    }

    const stageObserver = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      const nextWidth = Math.round(rect?.width ?? stage.clientWidth);
      const nextHeight = Math.round(rect?.height ?? stage.clientHeight);
      if (nextWidth > 0 && Math.abs(nextWidth - stageWidthRef.current) >= 4) {
        stageWidthRef.current = nextWidth;
        setStageWidthState(nextWidth);
        heightsRef.current = new Map();
        measuredScrollPagesRef.current = new Set();
        setHeightTick((t) => t + 1);
        if (pagesRef.current.length > 0) {
          seekLockUntilRef.current = Date.now() + 250;
          requestScrollTarget(
            pageIndexRef.current === 0 ? "start" : pageIndexRef.current,
          );
        }
      }
      if (nextHeight >= 0) {
        setScrollViewport((prev) =>
          prev.viewportHeight === nextHeight
            ? prev
            : { ...prev, viewportHeight: nextHeight },
        );
      }
    });
    stageObserver.observe(stage);

    const itemObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const el = entry.target as HTMLElement;
        const idx = Number(el.dataset.index ?? "-1");
        if (idx < 0 || Number.isNaN(idx)) {
          continue;
        }
        const meta = pageMetasRef.current[idx];
        const hasKnownDims = Boolean(
          meta?.width && meta?.height && meta.width > 0 && meta.height > 0,
        );
        if (!hasKnownDims && !measuredScrollPagesRef.current.has(idx)) {
          continue;
        }
        const nextHeight = entry.contentRect.height || el.offsetHeight;
        if (nextHeight > 0) {
          recordMeasuredScrollHeight(idx, nextHeight);
        }
      }
    });
    itemResizeObserverRef.current = itemObserver;
    for (const el of observedScrollElementsRef.current.values()) {
      itemObserver.observe(el);
    }

    return () => {
      stageObserver.disconnect();
      itemObserver.disconnect();
      itemResizeObserverRef.current = null;
    };
  }, [readMode, recordMeasuredScrollHeight, requestScrollTarget]);

  const bindScrollPageElement = useCallback(
    (index: number, el: HTMLElement | null) => {
      const prev = observedScrollElementsRef.current.get(index);
      if (prev && prev !== el) {
        itemResizeObserverRef.current?.unobserve(prev);
        observedScrollElementsRef.current.delete(index);
      }
      if (el) {
        observedScrollElementsRef.current.set(index, el);
        itemResizeObserverRef.current?.observe(el);
      }
    },
    [],
  );

  useEffect(() => {
    return () => {
      if (heightRafRef.current !== 0) {
        window.cancelAnimationFrame(heightRafRef.current);
      }
      if (scrollRafRef.current !== 0) {
        window.cancelAnimationFrame(scrollRafRef.current);
      }
      if (overscrollTimerRef.current !== undefined) {
        window.clearTimeout(overscrollTimerRef.current);
      }
      if (chromeToggleTimerRef.current !== undefined) {
        window.clearTimeout(chromeToggleTimerRef.current);
      }
      if (wheelLockTimerRef.current !== undefined) {
        window.clearTimeout(wheelLockTimerRef.current);
      }
    };
  }, []);

  // 长条模式：换话、恢复阅读进度或拖动底部滑块后同步滚动位置。
  useLayoutEffect(() => {
    const target = scrollTargetRef.current;
    const stage = stageRef.current;
    if (target === null || !stage || readMode !== "scroll" || pages.length === 0) {
      return;
    }
    scrollTargetRef.current = null;
    const offsets = offsetsRef.current;
    let nextScrollTop = 0;
    if (target === "end") {
      const totalHeight = offsets[offsets.length - 1] ?? stage.scrollHeight;
      const bottomLimit = Math.max(totalHeight, stage.scrollHeight);
      nextScrollTop = Math.max(0, bottomLimit - stage.clientHeight);
    } else if (target === "start") {
      nextScrollTop = 0;
    } else {
      const clampedIdx = Math.max(0, Math.min(target, pages.length - 1));
      nextScrollTop = offsets[clampedIdx] ?? 0;
    }
    stage.scrollTop = nextScrollTop;
    virtualScrollTopRef.current = nextScrollTop;
    if (Date.now() < seekLockUntilRef.current) {
      seekLockTargetTopRef.current = nextScrollTop;
    }
    setScrollViewport({
      scrollTop: nextScrollTop,
      viewportHeight: stage.clientHeight,
    });
  }, [pages, pageMetas, readMode, pageIndex, scrollOffsets, scrollJumpSeq]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listenExtractProgress((progress) => {
      if (!cancelled) {
        setExtractProgress(progress);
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
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (readMode === "scroll") {
      setNextChapterPreview(undefined);
      return;
    }
    const next = getAdjacentChapter(readingOrderChapters, selectedChapter, 1);
    if (!next) {
      setNextChapterPreview(undefined);
      return;
    }
    let cancelled = false;
    const peek = serviceRef.current.peekFirstPage;
    const request = peek
      ? peek(next.path)
      : Promise.resolve(undefined);
    void request
      .then((first) => {
        if (!cancelled) {
          setNextChapterPreview(first);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setNextChapterPreview(undefined);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [readingOrderChapters, selectedChapter, readMode]);

  useEffect(() => {
    if (!remoteChapter || !remoteProgress) return;
    if (position?.chapter.id === remoteChapter.id && position.pageIndex === remoteProgress.pageIndex) {
      savedRef.current = position;
      setResolvedProgress(remoteProgress);
    } else {
      setAutoPlay(false);
    }
  }, [remoteChapter, remoteProgress, position]);

  useEffect(() => {
    if (!position || remoteChapter || !position.pages.length) return;
    const timer = window.setTimeout(() => {
      if (loadedRef.current === position) savePosition(position, true);
    }, 350);
    return () => window.clearTimeout(timer);
  }, [position, remoteChapter, savePosition]);

  useEffect(() => {
    return () => {
      if (hideTimerRef.current !== undefined) {
        window.clearTimeout(hideTimerRef.current);
      }
    };
  }, []);

  function handleBack() {
    flushTelemetryRef.current();
    savePosition(loadedRef.current, true);
    onBack?.();
  }

  function scheduleHideChrome() {
    if (hideTimerRef.current !== undefined) {
      window.clearTimeout(hideTimerRef.current);
    }
    hideTimerRef.current = window.setTimeout(() => {
      if (!hoveringChromeRef.current) {
        setChromeVisible(false);
        chromeRef.current = false;
      }
    }, 2_400);
  }

  function revealChrome() {
    setChromeVisible(true);
    chromeRef.current = true;
    scheduleHideChrome();
  }

  function selectChapter(chapter: LocalChapter, page: PendingPage, fromRemote = false) {
    if (!fromRemote && chapter.id === selectedRef.current?.id &&
        (chapterLoadingRef.current || loadedRef.current?.pages.length)) {
      return;
    }
    savePosition(loadedRef.current, true);
    clearPosition();
    chapterLoadingRef.current = true;
    selectedRef.current = chapter;
    pendingPageRef.current = page;
    restoredRef.current = false;
    setRequest({ id: requestIdRef.current, chapter, fromRemote });
    // Return focus to the stage so subsequent Space presses turn pages instead
    // of re-activating a previously clicked "上话"/"下话" or drawer button.
    const active = document.activeElement as HTMLElement | null;
    if (active && active !== stageRef.current && active.tagName === "BUTTON") {
      active.blur();
    }
  }

  function goChapter(delta: number, page: PendingPage): boolean {
    const next = getAdjacentChapter(
      readingOrderRef.current,
      selectedRef.current,
      delta,
    );
    if (!next) {
      return false;
    }
    selectChapter(next, page);
    return true;
  }

  function getSpreadLayoutOptions(totalLength = pagesRef.current.length) {
    return {
      totalPages: totalLength,
      spreadCover: spreadCoverRef.current,
      spreadOffset: spreadOffsetRef.current,
      landscapePages: landscapePagesRef.current,
    };
  }

  function isSoloSpreadPage(
    index: number,
    totalLength = pagesRef.current.length,
  ): boolean {
    return isSoloSpreadPagePure(index, getSpreadLayoutOptions(totalLength));
  }

  function recordSpreadPageDimensions(
    index: number,
    img: HTMLImageElement,
  ): void {
    const { naturalWidth, naturalHeight } = img;
    if (naturalWidth > 0 && naturalHeight > 0 && naturalWidth > naturalHeight) {
      setLandscapePages((prev) => {
        if (prev.has(index)) {
          return prev;
        }
        const next = new Set(prev);
        next.add(index);
        landscapePagesRef.current = next;
        return next;
      });
    }
  }

  function turnPage(delta: number, options?: { fromRepeat?: boolean }) {
    if (chapterLoadingRef.current) {
      return;
    }
    const index = pageIndexRef.current;
    const length = pagesRef.current.length;
    const next = computeNextSpreadIndex(
      index,
      delta,
      readModeRef.current,
      getSpreadLayoutOptions(length),
    );
    if (next < 0) {
      if (options?.fromRepeat) {
        return;
      }
      if (goChapter(-1, "end") && zoomScaleRef.current > 1) {
        resetZoom();
      }
      return;
    }
    if (length === 0 || next >= length) {
      if (options?.fromRepeat) {
        return;
      }
      if (goChapter(1, "start") && zoomScaleRef.current > 1) {
        resetZoom();
      }
      return;
    }
    if (next !== index) {
      if (zoomScaleRef.current > 1) {
        resetZoom();
      }
      pageIndexRef.current = next;
      setPageIndex(next);
    }
  }

  function lastSpreadStart(length: number): number {
    return computeLastSpreadStart(
      readModeRef.current,
      getSpreadLayoutOptions(length),
    );
  }

  function alignSpreadIndex(index: number, length = pagesRef.current.length): number {
    return alignSpreadIndexPure(
      index,
      readModeRef.current,
      getSpreadLayoutOptions(length),
    );
  }

  useEffect(() => {
    setGridOpen(false);
  }, [selectedChapter?.id]);

  useEffect(() => {
    if (!autoPlay || pages.length === 0) {
      return;
    }
    if (readMode === "scroll") {
      let rafId = 0;
      let lastTs: number | null = null;
      let carry = 0;
      const pxPerSec = BASE_AUTO_SCROLL_PX_PER_SEC * autoPlaySpeed;

      const step = (ts: number) => {
        const stage = stageRef.current;
        if (lastTs !== null && stage) {
          const dtSec = Math.min(0.1, Math.max(0, (ts - lastTs) / 1000));
          carry += dtSec * pxPerSec;
          const wholePx = Math.floor(carry);
          if (wholePx >= 1) {
            carry -= wholePx;
            const maxScrollTop = Math.max(
              0,
              stage.scrollHeight - stage.clientHeight,
            );
            if (
              stage.scrollHeight > stage.clientHeight &&
              stage.scrollTop >= maxScrollTop - 1
            ) {
              if (!chapterLoadingRef.current && !goChapter(1, "start")) {
                setAutoPlay(false);
                return;
              }
            } else {
              stage.scrollTop += wholePx;
            }
          }
        }
        lastTs = ts;
        rafId = window.requestAnimationFrame(step);
      };

      rafId = window.requestAnimationFrame(step);
      return () => {
        window.cancelAnimationFrame(rafId);
      };
    }
    const intervalMs = Math.max(800, Math.round(4_000 / autoPlaySpeed));
    const id = window.setInterval(() => {
      turnPage(1);
    }, intervalMs);
    return () => window.clearInterval(id);
  }, [autoPlay, autoPlaySpeed, readMode, pages.length]);

  const { isFullscreen, isFullscreenRef, exitFullscreen, toggleFullscreen } =
    useReaderFullscreen(revealChrome);

  async function handleToggleCurrentBookmark() {
    const cid = comic?.id;
    const ch = selectedRef.current;
    if (!cid || !ch || pagesRef.current.length === 0) {
      return;
    }
    const targetPage = pageIndexRef.current;
    const toggleFn = serviceRef.current.toggleBookmark;
    if (toggleFn) {
      try {
        const next = await toggleFn({
          comicId: cid,
          chapterId: ch.id,
          chapterTitle: ch.title,
          pageIndex: targetPage,
        });
        setBookmarks(next);
      } catch {
        // Ignore error
      }
    } else {
      // Pure in-memory toggle when running standalone without service DB
      setBookmarks((prev) => {
        const exists = prev.some(
          (b) => b.chapterId === ch.id && b.pageIndex === targetPage,
        );
        if (exists) {
          return prev.filter(
            (b) => !(b.chapterId === ch.id && b.pageIndex === targetPage),
          );
        }
        return [
          {
            id: Date.now(),
            comicId: cid,
            chapterId: ch.id,
            chapterTitle: ch.title,
            pageIndex: targetPage,
            createdAt: new Date().toISOString(),
          },
          ...prev,
        ];
      });
    }
  }

  const currentPage = pages[pageIndex];
  const showSpreadPair = !isSoloSpreadPage(pageIndex, pages.length);
  const currentPageLabel = formatReaderPageLabel(
    pageIndex,
    pages.length,
    readMode,
    showSpreadPair,
  );

  const handleReportTelemetry = useCallback(
    (
      comicId: string,
      chapterId: string,
      newlyReadPages: number,
      durationSeconds: number,
    ) => {
      return serviceRef.current.recordTelemetry?.(
        comicId,
        chapterId,
        newlyReadPages,
        durationSeconds,
      );
    },
    [],
  );

  const { flushTelemetry } = useReadingTelemetry({
    comicId: position?.comicId,
    chapterId: position?.chapter.id,
    pageIndex,
    pageCount: pages.length,
    showSpreadPair: readMode === "spread" && showSpreadPair,
    onReport: handleReportTelemetry,
  });
  flushTelemetryRef.current = flushTelemetry;

  useReaderHotkeys({
    comic,
    stageRef,
    readModeRef,
    directionRef,
    spreadOffsetRef,
    scrollCustomWidthPctRef,
    chromeRef,
    isFullscreenRef,
    zoomScaleRef,
    bookmarkModalOpen,
    gridOpen,
    helpOpen,
    moreOpen,
    chaptersOpen,
    setBookmarkModalOpen,
    setGridOpen,
    setHelpOpen,
    setMoreOpen,
    setChaptersOpen,
    setAutoPlay,
    onToggleFavorite,
    onToggleBookmark: () => {
      void handleToggleCurrentBookmark();
    },
    onChangeSpreadOffset: changeSpreadOffset,
    onChangeScrollCustomWidthPct: changeScrollCustomWidthPct,
    onResetZoom: resetZoom,
    onExitFullscreen: exitFullscreen,
    onToggleFullscreen: toggleFullscreen,
    onRevealChrome: revealChrome,
    onBack: handleBack,
    onGoChapter: goChapter,
    onTurnPage: turnPage,
  });

  function scheduleHeightTick() {
    if (heightRafRef.current !== 0) {
      return;
    }
    heightRafRef.current = window.requestAnimationFrame(() => {
      heightRafRef.current = 0;
      setHeightTick((tick) => tick + 1);
    });
  }

  function scheduleChromeToggle(detail: number) {
    clearPendingChromeToggle();
    // Double-click emits click(detail=1) -> click(detail=2) -> dblclick.
    // Delaying the single-click chrome toggle and cancelling on detail>1 / dblclick
    // prevents the toolbar from flickering when zooming in or out via double-click.
    if (detail > 1) {
      return;
    }
    chromeToggleTimerRef.current = window.setTimeout(() => {
      chromeToggleTimerRef.current = undefined;
      if (chromeRef.current) {
        setChromeVisible(false);
        chromeRef.current = false;
      } else {
        revealChrome();
      }
    }, 220);
  }

  function handleStageClick(event: MouseEvent<HTMLButtonElement>) {
    if (consumeSuppressedClick()) {
      return;
    }
    // While zoomed in (> 100%), disable edge single-click page turning completely:
    // clicks only toggle chrome (or finish drag pan), so double-clicking anywhere
    // including the left/right edges resets zoom cleanly without turning pages.
    if (zoomScaleRef.current > 1) {
      scheduleChromeToggle(event.detail);
      return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const ratio = (event.clientX - rect.left) / Math.max(rect.width, 1);
    if (rect.width > 0 && ratio >= 0.32 && ratio <= 0.68) {
      scheduleChromeToggle(event.detail);
      return;
    }
    clearPendingChromeToggle();
    revealChrome();
    lastPageTurnClickAtRef.current = Date.now();
    const clickedLeft = ratio < 0.32;
    const goNext = direction === "rtl" ? clickedLeft : !clickedLeft;
    turnPage(goNext ? 1 : -1);
  }

  function handleScrollWheel(
    event: globalThis.WheelEvent,
    stage: HTMLDivElement,
  ) {
    const atBottom = stage.scrollTop + stage.clientHeight >= stage.scrollHeight - 4;
    const atTop = stage.scrollTop <= 4;
    const goingDown = event.deltaY > 0;
    if ((goingDown && !atBottom) || (!goingDown && !atTop) || event.deltaY === 0) {
      overscrollAccumRef.current = 0;
      if (overscrollHint) {
        setOverscrollHint(null);
      }
      return;
    }
    if (wheelLockRef.current || chapterLoadingRef.current) {
      return;
    }
    const hasScrollableOverflow = stage.scrollHeight > stage.clientHeight + 8;
    if (hasScrollableOverflow) {
      const targetAdj = getAdjacentChapter(
        readingOrderRef.current,
        selectedRef.current,
        goingDown ? 1 : -1,
      );
      if (!targetAdj) {
        return;
      }
      overscrollAccumRef.current += Math.abs(event.deltaY);
      if (overscrollTimerRef.current !== undefined) {
        window.clearTimeout(overscrollTimerRef.current);
      }
      overscrollTimerRef.current = window.setTimeout(() => {
        overscrollAccumRef.current = 0;
        setOverscrollHint(null);
      }, 1_100);
      if (overscrollAccumRef.current < 200) {
        setOverscrollHint(
          goingDown
            ? `继续下滑进入《${targetAdj.title}》`
            : `继续上滑返回《${targetAdj.title}》`,
        );
        return;
      }
      overscrollAccumRef.current = 0;
      setOverscrollHint(null);
    }
    wheelLockRef.current = true;
    if (wheelLockTimerRef.current !== undefined) {
      window.clearTimeout(wheelLockTimerRef.current);
    }
    wheelLockTimerRef.current = window.setTimeout(() => {
      wheelLockTimerRef.current = undefined;
      wheelLockRef.current = false;
    }, 600);
    goChapter(goingDown ? 1 : -1, goingDown ? "start" : "end");
  }

  function handleStageScroll(stage: HTMLDivElement) {
    if (scrollRafRef.current !== 0) {
      return;
    }
    scrollRafRef.current = window.requestAnimationFrame(() => {
      scrollRafRef.current = 0;
      const nextScrollTop = stage.scrollTop;
      const nextViewportHeight = stage.clientHeight;
      virtualScrollTopRef.current = nextScrollTop;
      setScrollViewport((prev) =>
        Math.abs(prev.scrollTop - nextScrollTop) < 1 &&
        prev.viewportHeight === nextViewportHeight
          ? prev
          : { scrollTop: nextScrollTop, viewportHeight: nextViewportHeight },
      );
      if (pagesRef.current.length === 0) {
        return;
      }
      if (Date.now() < seekLockUntilRef.current) {
        const lockedTop = seekLockTargetTopRef.current;
        if (lockedTop === null || Math.abs(nextScrollTop - lockedTop) <= 80) {
          return;
        }
        seekLockUntilRef.current = 0;
        seekLockTargetTopRef.current = null;
      }
      const atBottom =
        stage.scrollHeight > nextViewportHeight &&
        nextScrollTop + nextViewportHeight >= stage.scrollHeight - 4;
      const closest = atBottom
        ? pagesRef.current.length - 1
        : findPageIndexAtOffset(
            offsetsRef.current,
            nextScrollTop <= 2 ? 0 : nextScrollTop + nextViewportHeight / 2,
          );
      if (closest !== pageIndexRef.current) {
        pageIndexRef.current = closest;
        setPageIndex(closest);
      }
    });
  }

  function handleNativeWheel(event: globalThis.WheelEvent) {
    if (event.ctrlKey) {
      event.preventDefault();
      if (event.deltaY === 0) {
        return;
      }
      if (readMode === "scroll") {
        const defaultPct = scrollWidthPresetToNumber(scrollWidthRef.current);
        const deltaPct = event.deltaY < 0 ? 6 : -6;
        const base = scrollCustomWidthPctRef.current ?? defaultPct;
        const nextPct = Math.min(100, Math.max(35, base + deltaPct));
        changeScrollCustomWidthPct(nextPct);
        return;
      }
      const delta = event.deltaY < 0 ? 0.25 : -0.25;
      applyAnchoredZoom(
        zoomScaleRef.current + delta,
        event.clientX,
        event.clientY,
      );
      return;
    }
    if (readMode === "scroll") {
      const stage = stageRef.current;
      if (stage) {
        handleScrollWheel(event, stage);
      }
      return;
    }
    if (Math.abs(event.deltaY) < 20) {
      return;
    }
    if (wheelLockRef.current || chapterLoadingRef.current) {
      return;
    }
    wheelLockRef.current = true;
    if (wheelLockTimerRef.current !== undefined) {
      window.clearTimeout(wheelLockTimerRef.current);
    }
    wheelLockTimerRef.current = window.setTimeout(() => {
      wheelLockTimerRef.current = undefined;
      wheelLockRef.current = false;
    }, 280);
    turnPage(event.deltaY > 0 ? 1 : -1);
  }

  handleWheelRef.current = handleNativeWheel;

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) {
      return;
    }
    const listener = (event: globalThis.WheelEvent) => {
      handleWheelRef.current(event);
    };
    stage.addEventListener("wheel", listener, { passive: false });
    return () => {
      stage.removeEventListener("wheel", listener);
    };
  }, []);

  function persistPrefs(next: Partial<LibraryComic>) {
    if (comic && onComicChange) {
      const effectiveScrollWidth =
        next.scrollWidth !== undefined
          ? next.scrollWidth
          : scrollCustomWidthPctRef.current ??
            scrollWidthPresetToNumber(scrollWidthRef.current);
      onComicChange({
        ...comic,
        readingDirection: next.readingDirection ?? directionRef.current,
        fitMode: next.fitMode ?? fitModeRef.current,
        readMode: next.readMode ?? readModeRef.current,
        spreadOffset: next.spreadOffset ?? spreadOffsetRef.current,
        imageFilter:
          next.imageFilter !== undefined ? next.imageFilter : imageFilterRef.current,
        scrollWidth: effectiveScrollWidth,
        prefsCustomized: true,
      });
    }
  }

  function changeDirection(next: ReadingDirection) {
    directionRef.current = next;
    setDirection(next);
    persistPrefs({ readingDirection: next });
  }

  function changeFit(next: FitMode) {
    fitModeRef.current = next;
    setFitMode(next);
    persistPrefs({ fitMode: next });
  }

  function changeReadMode(next: ReadMode) {
    readModeRef.current = next;
    if (next === "scroll") {
      requestScrollTarget(
        pageIndexRef.current === 0 ? "start" : pageIndexRef.current,
      );
    } else if (next === "spread") {
      const aligned = alignSpreadIndex(
        pageIndexRef.current,
        pagesRef.current.length,
      );
      if (aligned !== pageIndexRef.current) {
        pageIndexRef.current = aligned;
        setPageIndex(aligned);
      }
    }
    setReadMode(next);
    persistPrefs({ readMode: next });
  }

  function changeSpreadCover(next: boolean) {
    spreadCoverRef.current = next;
    saveSpreadCover(next);
    setSpreadCover(next);
    if (readModeRef.current === "spread" && pagesRef.current.length > 0) {
      const aligned = alignSpreadIndex(
        pageIndexRef.current,
        pagesRef.current.length,
      );
      if (aligned !== pageIndexRef.current) {
        pageIndexRef.current = aligned;
        setPageIndex(aligned);
      }
    }
  }

  function changeSpreadOffset(next: boolean) {
    spreadOffsetRef.current = next;
    setSpreadOffset(next);
    if (readModeRef.current === "spread" && pagesRef.current.length > 0) {
      const aligned = alignSpreadIndex(
        pageIndexRef.current,
        pagesRef.current.length,
      );
      if (aligned !== pageIndexRef.current) {
        pageIndexRef.current = aligned;
        setPageIndex(aligned);
      }
    }
    persistPrefs({ spreadOffset: next });
  }

  function changeImageFilter(next: ImageFilterPreset) {
    imageFilterRef.current = next;
    setImageFilter(saveImageFilterPreset(next));
    persistPrefs({ imageFilter: next });
  }

  function changeScrollWidthPreset(next: ScrollWidth) {
    scrollWidthRef.current = next;
    scrollCustomWidthPctRef.current = null;
    setScrollWidth(next);
    setScrollCustomWidthPct(null);
    saveScrollWidth(next);
    persistPrefs({ scrollWidth: scrollWidthPresetToNumber(next) });
  }

  function changeScrollCustomWidthPct(next: number | null) {
    scrollCustomWidthPctRef.current = next;
    setScrollCustomWidthPct(next);
    persistPrefs({
      scrollWidth: next ?? scrollWidthPresetToNumber(scrollWidthRef.current),
    });
  }

  function selectAutoPlaySpeed(speed: AutoPlaySpeed) {
    setAutoPlaySpeed(saveAutoPlaySpeed(speed));
  }

  function cycleAutoPlaySpeed() {
    const idx = AUTO_PLAY_SPEEDS.indexOf(autoPlaySpeed);
    const next = AUTO_PLAY_SPEEDS[(idx + 1) % AUTO_PLAY_SPEEDS.length];
    selectAutoPlaySpeed(next);
  }

  const prevReadingChapter = getAdjacentChapter(
    readingOrderChapters,
    selectedChapter,
    -1,
  );
  const nextReadingChapter = getAdjacentChapter(
    readingOrderChapters,
    selectedChapter,
    1,
  );
  const hasPrevChapter = Boolean(prevReadingChapter);
  const hasNextChapter = Boolean(nextReadingChapter);
  const displayedChapters = useMemo(
    () => sortSeriesChapters(chapters, chapterSortDesc),
    [chapters, chapterSortDesc],
  );
  const updatedChapterIds = useMemo(
    () => resolveUpdatedChapterIds(chapters, comic),
    [chapters, comic],
  );
  const preloadBackwardPages = useMemo(() => {
    const count = readMode === "spread" ? 4 : 2;
    const start = Math.max(0, pageIndex - count);
    return pages.slice(start, pageIndex).map((src, offset) => ({
      src,
      index: start + offset,
    }));
  }, [pages, pageIndex, readMode]);
  const preloadForwardPages = useMemo(() => {
    const start =
      readMode === "spread" && showSpreadPair ? pageIndex + 2 : pageIndex + 1;
    return pages.slice(start, start + 6).map((src, offset) => ({
      src,
      index: start + offset,
    }));
  }, [pages, pageIndex, readMode, showSpreadPair]);
  const isCurrentPageBookmarked = Boolean(
    selectedChapter &&
      bookmarks.some(
        (b) => b.chapterId === selectedChapter.id && b.pageIndex === pageIndex,
      ),
  );
  const extractLabel =
    extractProgress && extractProgress.total > 0
      ? `正在解压 ${extractProgress.current}/${extractProgress.total}`
      : readerMessage;

  return (
    <section
      className={chromeVisible ? "reader-view" : "reader-view chrome-hidden"}
      aria-labelledby="reader-title"
      onMouseMove={revealChrome}
    >
      <header
        className="reader-toolbar"
        onMouseEnter={() => {
          hoveringChromeRef.current = true;
          setChromeVisible(true);
        }}
        onMouseLeave={() => {
          hoveringChromeRef.current = false;
          scheduleHideChrome();
        }}
      >
        <div className="reader-toolbar-left">
          {onBack && (
            <button
              className="secondary-action compact-action"
              type="button"
              onClick={handleBack}
              aria-label="返回书库"
            >
              <ChevronLeft size={16} aria-hidden="true" />
              返回
            </button>
          )}
          <h1 id="reader-title">{comic?.name ?? "阅读"}</h1>
        </div>
        <div className="reader-toolbar-right">
          <button
            className="tool-button"
            type="button"
            disabled={!hasPrevChapter}
            aria-label="切换上一话"
            title={
              prevReadingChapter
                ? `上一话：${prevReadingChapter.title} ([)`
                : "已是第一话"
            }
            onClick={() => goChapter(-1, "start")}
          >
            上话
          </button>
          <button
            className="tool-button"
            type="button"
            disabled={!hasNextChapter}
            aria-label="切换下一话"
            title={
              nextReadingChapter
                ? `下一话：${nextReadingChapter.title} (])`
                : "已是最后一话"
            }
            onClick={() => goChapter(1, "start")}
          >
            下话
          </button>
          <button
            className={chaptersOpen ? "tool-button active" : "tool-button"}
            type="button"
            onClick={() => setChaptersOpen((value) => !value)}
            aria-pressed={chaptersOpen}
          >
            目录
          </button>
          <button
            className={gridOpen ? "tool-button active" : "tool-button"}
            type="button"
            disabled={pages.length === 0}
            onClick={() => setGridOpen((value) => !value)}
            aria-pressed={gridOpen}
            title="页面缩略图概览 (G)"
          >
            概览
          </button>
          {selectedChapter && pages.length > 0 && (
            <button
              className={
                isCurrentPageBookmarked ? "tool-button active" : "tool-button"
              }
              type="button"
              aria-pressed={isCurrentPageBookmarked}
              aria-label={
                isCurrentPageBookmarked ? "取消当前页书签" : "添加当前页书签"
              }
              title="添加/取消当前页书签 (B)"
              onClick={() => void handleToggleCurrentBookmark()}
            >
              {isCurrentPageBookmarked ? "已书签" : "加书签"}
            </button>
          )}
          {bookmarks.length > 0 && (
            <button
              className={bookmarkModalOpen ? "tool-button active" : "tool-button"}
              type="button"
              aria-label="打开书签列表"
              onClick={() => setBookmarkModalOpen((v) => !v)}
            >
              书签 ({bookmarks.length})
            </button>
          )}
          {readMode === "spread" && (
            <button
              type="button"
              className={spreadOffset ? "tool-button active" : "tool-button"}
              aria-pressed={spreadOffset}
              title="修正双页跨页奇偶错位 (Shift+P / O)"
              onClick={() => changeSpreadOffset(!spreadOffset)}
            >
              跨页偏移
            </button>
          )}
          <Select
            label="页面适配"
            value={fitMode}
            options={[
              { value: "contain", label: "适应" },
              { value: "width", label: "宽度" },
              { value: "height", label: "高度" },
              { value: "original", label: "原图" },
            ]}
            onChange={changeFit}
          />
          {zoomScale > 1 && (
            <button
              type="button"
              className="tool-button active"
              aria-label="重置缩放"
              title="点击还原 100% 缩放（快捷键 0 或双击画面）"
              onClick={resetZoom}
            >
              {Math.round(zoomScale * 100)}%
            </button>
          )}
          {readMode === "scroll" && scrollCustomWidthPct !== null && (
            <button
              type="button"
              className="tool-button active"
              aria-label="重置条漫宽度"
              title="点击恢复预设条漫宽度（快捷键 0）"
              onClick={() => changeScrollCustomWidthPct(null)}
            >
              宽 {scrollCustomWidthPct}%
            </button>
          )}
          {autoPlay && (
            <>
              <button
                type="button"
                className="tool-button active"
                aria-label="停止自动阅读"
                title="正在自动阅读，点击暂停（快捷键 P）"
                onClick={() => setAutoPlay(false)}
              >
                自动中
              </button>
              <button
                type="button"
                className="tool-button"
                aria-label="切换自动阅读速度"
                title="点击切换自动阅读速度（1x / 1.5x / 2x / 3x）"
                onClick={cycleAutoPlaySpeed}
              >
                {autoPlaySpeed}x
              </button>
            </>
          )}
          <div className="reader-more" ref={moreRef}>
            <button
              className={moreOpen ? "tool-button active" : "tool-button"}
              type="button"
              onClick={() => setMoreOpen((value) => !value)}
            >
              更多
            </button>
            {moreOpen && (
              <ReaderMoreMenu
                readMode={readMode}
                spreadCover={spreadCover}
                spreadOffset={spreadOffset}
                scrollWidth={scrollWidth}
                scrollCustomWidthPct={scrollCustomWidthPct}
                scrollSeamless={scrollSeamless}
                direction={direction}
                imageFilter={imageFilter}
                autoPlay={autoPlay}
                autoPlaySpeed={autoPlaySpeed}
                isFullscreen={isFullscreen}
                onChangeReadMode={changeReadMode}
                onToggleSpreadCover={() => changeSpreadCover(!spreadCover)}
                onToggleSpreadOffset={() => changeSpreadOffset(!spreadOffset)}
                onChangeScrollWidthPreset={changeScrollWidthPreset}
                onToggleScrollSeamless={() => {
                  setScrollSeamless((prev) => {
                    const next = !prev;
                    saveScrollSeamless(next);
                    return next;
                  });
                }}
                onChangeDirection={changeDirection}
                onChangeImageFilter={changeImageFilter}
                onSelectAutoPlaySpeed={selectAutoPlaySpeed}
                onToggleAutoPlay={() => setAutoPlay((prev) => !prev)}
                onToggleFullscreen={() => void toggleFullscreen()}
                onOpenHelp={() => {
                  setMoreOpen(false);
                  setHelpOpen(true);
                }}
              />
            )}
          </div>
          <span className="reader-page-count">{currentPageLabel}</span>
        </div>
      </header>

      <div className={chaptersOpen ? "reader-shell" : "reader-shell chapters-collapsed"}>
        {chaptersOpen && (
          <ReaderChapterDrawer
            totalChapterCount={chapters.length}
            displayedChapters={displayedChapters}
            selectedChapterId={selectedChapter?.id}
            pageIndex={pageIndex}
            currentPagesCount={pages.length}
            extractLabel={extractLabel}
            chapterSortDesc={chapterSortDesc}
            updatedChapterIds={updatedChapterIds}
            onToggleSortDesc={() => {
              setChapterSortDesc((prev) => {
                const next = !prev;
                saveSeriesChapterSortDesc(next);
                return next;
              });
            }}
            onSelectChapter={(chapter) => selectChapter(chapter, "resume")}
          />
        )}

        <div
          ref={stageRef}
          tabIndex={-1}
          className={[
            readMode === "scroll" ? "reader-stage scroll-mode" : "reader-stage",
            imageFilter !== "none" ? `filter-${imageFilter}` : "",
          ]
            .filter(Boolean)
            .join(" ")}
          onScroll={
            readMode === "scroll"
              ? (event) => handleStageScroll(event.currentTarget)
              : undefined
          }
        >
          {readMode === "scroll" && pages.length > 0 && !imageFailed && virtualWindow ? (
            <div
              className={`reader-scroll width-${scrollWidth}${
                scrollSeamless ? "" : " spaced"
              }`}
            >
              {virtualWindow.startIndex > 0 && virtualWindow.topSpacerHeight > 0 && (
                <div
                  data-testid="reader-scroll-top-spacer"
                  style={{ height: virtualWindow.topSpacerHeight }}
                />
              )}
              {pages
                .slice(virtualWindow.startIndex, virtualWindow.endIndex + 1)
                .map((page, sliceIndex) => {
                  const index = virtualWindow.startIndex + sliceIndex;
                  const perPageKey = pageReloadKeys[index] ?? 0;
                  const meta = pageMetas[index];
                  const hasKnownDims = Boolean(
                    meta?.width && meta?.height && meta.width > 0 && meta.height > 0,
                  );
                  const estimatedHeight =
                    estimatedScrollHeights[index] ?? DEFAULT_ESTIMATED_PAGE_HEIGHT;
                  if (failedScrollPages.has(index)) {
                    return (
                      <div
                        key={`${page}-${index}-err`}
                        ref={(el) => bindScrollPageElement(index, el)}
                        data-index={index}
                        className="reader-scroll-page-error"
                      >
                        <span>第 {index + 1} 页加载失败</span>
                        <button
                          type="button"
                          className="secondary-action"
                          onClick={() => {
                            setFailedScrollPages((prev) => {
                              const next = new Set(prev);
                              next.delete(index);
                              return next;
                            });
                            setPageReloadKeys((prev) => ({
                              ...prev,
                              [index]: (prev[index] ?? 0) + 1,
                            }));
                          }}
                        >
                          重试本页
                        </button>
                      </div>
                    );
                  }
                  const imgStyle: React.CSSProperties = {};
                  if (scrollCustomWidthPct !== null) {
                    imgStyle.width = `${scrollCustomWidthPct}%`;
                    imgStyle.maxWidth = "100%";
                  }
                  if (hasKnownDims && meta?.width && meta?.height) {
                    imgStyle.aspectRatio = `${meta.width} / ${meta.height}`;
                  } else if (!measuredScrollPagesRef.current.has(index)) {
                    imgStyle.minHeight = `${estimatedHeight}px`;
                  }
                  return (
                    <img
                      key={`${page}-${index}-${reloadKey}-${perPageKey}`}
                      ref={(el) => bindScrollPageElement(index, el)}
                      data-index={index}
                      className={`reader-page-image fit-${fitMode}`}
                      style={
                        Object.keys(imgStyle).length > 0 ? imgStyle : undefined
                      }
                      width={hasKnownDims ? (meta?.width ?? undefined) : undefined}
                      height={hasKnownDims ? (meta?.height ?? undefined) : undefined}
                      decoding="async"
                      src={toImageSrc(page)}
                      alt={`${selectedChapter?.title ?? ""} 第 ${index + 1} 页`}
                      onError={() => {
                        setFailedScrollPages((prev) => {
                          const next = new Set(prev);
                          next.add(index);
                          return next;
                        });
                      }}
                      onLoad={(event) => {
                        const img = event.currentTarget;
                        const { naturalWidth, naturalHeight, offsetHeight, offsetWidth } =
                          img;
                        let measuredHeight = 0;
                        if (
                          offsetHeight > 0 &&
                          (hasKnownDims ||
                            measuredScrollPagesRef.current.has(index) ||
                            naturalWidth === 0)
                        ) {
                          measuredHeight = offsetHeight;
                        } else if (naturalWidth > 0 && naturalHeight > 0) {
                          if (fitModeRef.current === "original") {
                            measuredHeight = naturalHeight;
                          } else if (fitModeRef.current === "height") {
                            const maxH = Math.max(
                              300,
                              (stageRef.current?.clientHeight || 800) - 120,
                            );
                            measuredHeight = Math.min(naturalHeight, maxH);
                          } else {
                            const widthForScale =
                              offsetWidth > 0 ? offsetWidth : columnWidthRef.current;
                            measuredHeight = Math.round(
                              (naturalHeight / naturalWidth) * widthForScale,
                            );
                          }
                        } else if (offsetHeight > 0) {
                          measuredHeight = offsetHeight;
                        }
                        if (measuredHeight > 0) {
                          recordMeasuredScrollHeight(index, measuredHeight);
                        }
                      }}
                    />
                  );
                })}
              {virtualWindow.endIndex < pages.length - 1 &&
                virtualWindow.bottomSpacerHeight > 0 && (
                <div
                  data-testid="reader-scroll-bottom-spacer"
                  style={{ height: virtualWindow.bottomSpacerHeight }}
                />
              )}
              <div className="reader-scroll-end">
                {overscrollHint && (
                  <span className="reader-overscroll-pill" role="status">
                    {overscrollHint}
                  </span>
                )}
                {hasNextChapter ? (
                  <button
                    type="button"
                    className="secondary-action"
                    onClick={() => goChapter(1, "start")}
                  >
                    下一话
                  </button>
                ) : (
                  <span className="muted">已是最后一话</span>
                )}
              </div>
            </div>
          ) : readMode === "spread" && currentPage && selectedChapter && !imageFailed ? (
            <button
              type="button"
              className={
                zoomScale > 1
                  ? "reader-page-hit reader-spread is-zoomed"
                  : "reader-page-hit reader-spread"
              }
              onClick={handleStageClick}
              onDoubleClick={handleStageDoubleClick}
              onMouseDown={handleStageMouseDown}
              onMouseMove={handleStageMouseMove}
              onMouseUp={handleStageMouseUp}
              onMouseLeave={handleStageMouseUp}
              aria-label="点击翻页"
            >
              <div className="reader-spread-canvas" style={zoomStyle}>
                {direction === "rtl" && showSpreadPair && pages[pageIndex + 1] ? (
                  <img
                    key={`${pages[pageIndex + 1]}-${reloadKey}`}
                    className={`reader-page-image fit-${fitMode}`}
                    decoding="async"
                    src={toImageSrc(pages[pageIndex + 1])}
                    alt={`${selectedChapter.title} 第 ${pageIndex + 2} 页`}
                    draggable={false}
                    onError={() => setImageFailed(true)}
                    onLoad={(event) =>
                      recordSpreadPageDimensions(pageIndex + 1, event.currentTarget)
                    }
                  />
                ) : null}
                <img
                  key={`${currentPage}-${reloadKey}`}
                  className={`reader-page-image fit-${fitMode}`}
                  decoding="async"
                  src={toImageSrc(currentPage)}
                  alt={`${selectedChapter.title} 第 ${pageIndex + 1} 页`}
                  draggable={false}
                  onError={() => {
                    setPrimaryImageReady(true);
                    setImageFailed(true);
                  }}
                  onLoad={(event) => {
                    setPrimaryImageReady(true);
                    recordSpreadPageDimensions(pageIndex, event.currentTarget);
                  }}
                />
                {direction !== "rtl" && showSpreadPair && pages[pageIndex + 1] ? (
                  <img
                    key={`${pages[pageIndex + 1]}-${reloadKey}`}
                    className={`reader-page-image fit-${fitMode}`}
                    decoding="async"
                    src={toImageSrc(pages[pageIndex + 1])}
                    alt={`${selectedChapter.title} 第 ${pageIndex + 2} 页`}
                    draggable={false}
                    onError={() => setImageFailed(true)}
                    onLoad={(event) =>
                      recordSpreadPageDimensions(pageIndex + 1, event.currentTarget)
                    }
                  />
                ) : null}
              </div>
            </button>
          ) : currentPage && selectedChapter && !imageFailed ? (
            <button
              type="button"
              className={
                zoomScale > 1 ? "reader-page-hit is-zoomed" : "reader-page-hit"
              }
              onClick={handleStageClick}
              onDoubleClick={handleStageDoubleClick}
              onMouseDown={handleStageMouseDown}
              onMouseMove={handleStageMouseMove}
              onMouseUp={handleStageMouseUp}
              onMouseLeave={handleStageMouseUp}
              aria-label="点击翻页"
            >
              <img
                key={`${currentPage}-${reloadKey}`}
                className={`reader-page-image fit-${fitMode}`}
                style={zoomStyle}
                decoding="async"
                src={toImageSrc(currentPage)}
                alt={`${selectedChapter.title} 第 ${pageIndex + 1} 页`}
                draggable={false}
                onLoad={() => setPrimaryImageReady(true)}
                onError={() => {
                  setPrimaryImageReady(true);
                  setImageFailed(true);
                }}
              />
            </button>
          ) : imageFailed && selectedChapter ? (
            <div className="reader-error">
              <p>无法加载图片</p>
              <code>{currentPage}</code>
              <button
                type="button"
                className="secondary-action"
                onClick={() => {
                  setImageFailed(false);
                  setReloadKey((value) => value + 1);
                }}
              >
                重试
              </button>
            </div>
          ) : (
            <p className="muted empty-line">{extractLabel || "—"}</p>
          )}
        </div>
      </div>

      {readMode !== "scroll" && primaryImageReady && (
        <div className="reader-preload" aria-hidden="true">
          {preloadBackwardPages.map((backwardItem) => (
            <img
              key={`prev-${backwardItem.src}-${backwardItem.index}`}
              src={toImageSrc(backwardItem.src)}
              alt=""
              decoding="async"
              onLoad={(event) =>
                recordSpreadPageDimensions(backwardItem.index, event.currentTarget)
              }
            />
          ))}
          {preloadForwardPages.map((forwardItem) => (
            <img
              key={`next-${forwardItem.src}-${forwardItem.index}`}
              src={toImageSrc(forwardItem.src)}
              alt=""
              decoding="async"
              onLoad={(event) =>
                recordSpreadPageDimensions(forwardItem.index, event.currentTarget)
              }
            />
          ))}
          {nextChapterPreview && (
            <img src={toImageSrc(nextChapterPreview)} alt="" decoding="async" />
          )}
        </div>
      )}

      {remoteProgress && remoteChapter && (
        <ConfirmDialog
          title="另一台设备更新了阅读进度"
          message={`另一台设备已读到《${remoteChapter.title}》第 ${remoteProgress.pageIndex + 1} 页。`}
          confirmLabel="跳到另一设备位置"
          cancelLabel="继续本机"
          onCancel={() => {
            savedRef.current = undefined;
            setResolvedProgress(remoteProgress);
          }}
          onConfirm={() => {
            setResolvedProgress(remoteProgress);
            if (position?.chapter.id === remoteChapter.id && position.pages.length) {
              const next = alignSpreadIndex(Math.min(remoteProgress.pageIndex, pages.length - 1));
              setPageIndex(next);
              if (readMode === "scroll") requestScrollTarget(next);
              savedRef.current = loadedRef.current;
            } else {
              selectChapter(remoteChapter, remoteProgress.pageIndex, true);
            }
          }}
        />
      )}

      {position && selectedChapter && pages.length > 0 && (
        <ReaderFooterScrubber
          chapterTitle={selectedChapter.title}
          pages={pages}
          pageThumbs={pageThumbs}
          hasThumbnailService={hasThumbnailService}
          pageIndex={pageIndex}
          currentPageLabel={currentPageLabel}
          toImageSrc={toImageSrc}
          onRequestThumbnails={handleRequestThumbnails}
          onToggleGrid={() => setGridOpen((v) => !v)}
          onSeekPage={(rawNext) => {
            const next =
              readMode === "spread"
                ? alignSpreadIndex(rawNext, pages.length)
                : rawNext;
            if (readMode === "scroll") {
              seekLockUntilRef.current = Date.now() + 250;
              requestScrollTarget(
                next === 0
                  ? "start"
                  : next >= pages.length - 1
                    ? "end"
                    : next,
              );
            }
            pageIndexRef.current = next;
            setPageIndex(next);
          }}
        />
      )}

      {gridOpen && pages.length > 0 && (
        <ReaderThumbnailModal
          title={selectedChapter?.title ?? comic?.name}
          pages={pages}
          pageThumbs={pageThumbs}
          hasThumbnailService={hasThumbnailService}
          pageIndex={pageIndex}
          toImageSrc={toImageSrc}
          onClose={() => setGridOpen(false)}
          onSelectPage={(idx) => {
            if (readMode === "scroll") {
              seekLockUntilRef.current = Date.now() + 250;
              requestScrollTarget(idx === 0 ? "start" : idx);
            }
            setPageIndex(alignSpreadIndex(idx));
            setGridOpen(false);
          }}
        />
      )}

      {bookmarkModalOpen && (
        <ReaderBookmarkModal
          comicTitle={comic?.name}
          bookmarks={bookmarks}
          onClose={() => setBookmarkModalOpen(false)}
          onJumpToBookmark={(bm) => {
            setBookmarkModalOpen(false);
            if (position?.chapter.id === bm.chapterId) {
              if (readMode === "scroll") {
                seekLockUntilRef.current = Date.now() + 250;
                requestScrollTarget(
                  bm.pageIndex === 0 ? "start" : bm.pageIndex,
                );
              }
              setPageIndex(alignSpreadIndex(bm.pageIndex));
              return;
            }
            const targetChapter = chapters.find((ch) => ch.id === bm.chapterId);
            if (targetChapter) {
              selectChapter(targetChapter, bm.pageIndex);
            }
          }}
          onRemoveBookmark={(bm) => {
            const cid = comic?.id;
            if (!cid) {
              return;
            }
            const toggleFn = serviceRef.current.toggleBookmark;
            if (toggleFn) {
              void toggleFn({
                comicId: cid,
                chapterId: bm.chapterId,
                chapterTitle: bm.chapterTitle,
                pageIndex: bm.pageIndex,
              })
                .then(setBookmarks)
                .catch(() => undefined);
            } else {
              setBookmarks((prev) => prev.filter((item) => item.id !== bm.id));
            }
          }}
        />
      )}

      {helpOpen && <ReaderHelpDialog onClose={() => setHelpOpen(false)} />}
    </section>
  );
});
