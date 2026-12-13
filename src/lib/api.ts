import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import type {
  ApplyBatchBindRequest,
  ApplyBatchBindResult,
  BatchBindScanProgress,
  BatchBindStateReport,
  BatchImportDiscoverRequest,
  BatchImportDiscoverResult,
  CacheStats,
  CancelMangaConTasksResult,
  ChapterPageMeta,
  ClearMangaConFinishedTasksResult,
  ComicCollection,
  DatabaseStorageStats,
  DeleteLibraryComicResult,
  DeleteMissingComicsResult,
  DesktopIntegrationPrefs,
  DiscoverBatchImportProgress,
  DiscoverCatalogResponse,
  DiscoverQuery,
  DuplicateScanReport,
  ExecuteDeduplicateRequest,
  ExecuteDeduplicateResult,
  ExtractProgress,
  FitMode,
  ImageFilterPreset,
  ImportMangaConUrlCommandResult,
  ImportMangaConUrlRequest,
  LanServerConfig,
  LanServerStatus,
  LibraryBackupExportReport,
  LibraryBackupImportReport,
  LibraryComic,
  LibraryDelta,
  LibraryFsChangedPayload,
  LibraryPaths,
  LoadLibraryResult,
  LocalChapter,
  LocalUpdateCheckResult,
  MangaConOverview,
  MangaConUpdatePolicy,
  MangaConWorkerEvent,
  NetworkConnectivityReport,
  NetworkProxyConfig,
  NetworkProxyMode,
  PackCbzReport,
  PageBookmark,
  ParsedMangaUrlResult,
  QueueMangaConUpdatesCommandResult,
  QuickImportDiscoverRequest,
  QuickImportDiscoverResult,
  ReadMode,
  ReadingDirection,
  ReadingInsights,
  RepairMangaConFailedTasksCommandResult,
  ResumeMangaConUnfinishedTasksCommandResult,
  ScanLibraryResult,
  ScanProgress,
  SingleMangaRemoteCheckResult,
  WebpSlimProgress,
  WebpSlimReport,
} from "./types";
import { RECYCLE_BIN_UNAVAILABLE_PREFIX } from "./types";

export { RECYCLE_BIN_UNAVAILABLE_PREFIX };

export function isRecycleBinUnavailableError(cause: unknown): boolean {
  const message = cause instanceof Error ? cause.message : String(cause ?? "");
  return message.includes(RECYCLE_BIN_UNAVAILABLE_PREFIX);
}

function isWindowsDesktopPlatform(): boolean {
  if (typeof navigator === "undefined") {
    return true;
  }
  const platform = navigator.platform ?? "";
  const ua = navigator.userAgent ?? "";
  return /win/i.test(platform) || /windows/i.test(ua);
}

export function toAssetUrl(filePath: string): string {
  if (!filePath) {
    return "";
  }
  if (filePath.startsWith("zip://")) {
    const isTauriWebView =
      typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
    if (isTauriWebView) {
      const encoded = encodeURIComponent(filePath);
      return isWindowsDesktopPlatform()
        ? `http://comic.localhost/page?src=${encoded}`
        : `comic://localhost/page?src=${encoded}`;
    }
    return `comic://${filePath}`;
  }
  try {
    return convertFileSrc(filePath);
  } catch {
    return filePath;
  }
}

export function loadLibrary(paths: LibraryPaths): Promise<LoadLibraryResult> {
  return invoke<LoadLibraryResult>("load_library", {
    bookshelfRoot: paths.bookshelfRoot,
    databasePath: paths.databasePath,
    extraRoots: paths.extraRoots ?? [],
  });
}

export function scanLibrary(paths: LibraryPaths): Promise<ScanLibraryResult> {
  return invoke<ScanLibraryResult>("scan_library", {
    bookshelfRoot: paths.bookshelfRoot,
    databasePath: paths.databasePath,
    extraRoots: paths.extraRoots ?? [],
  });
}

export function cancelLibraryScan(): Promise<void> {
  return invoke<void>("cancel_library_scan");
}

export function scanLocalChapters(options: {
  comicId: string;
  comicDirectory: string;
  databasePath?: string;
  force?: boolean;
}): Promise<LocalChapter[]> {
  return invoke<LocalChapter[]>("scan_local_chapters", {
    comicId: options.comicId,
    comicDirectory: options.comicDirectory,
    databasePath: options.databasePath,
    force: options.force ?? false,
  });
}

export function listChapterPages(options: {
  chapterPath: string;
  bookshelfRoot?: string;
}): Promise<string[]> {
  return invoke<string[]>("list_chapter_pages", {
    chapterPath: options.chapterPath,
    bookshelfRoot: options.bookshelfRoot,
  });
}

export function listChapterPageMetas(options: {
  chapterPath: string;
  bookshelfRoot?: string;
}): Promise<ChapterPageMeta[]> {
  return invoke<ChapterPageMeta[]>("list_chapter_page_metas", {
    chapterPath: options.chapterPath,
    bookshelfRoot: options.bookshelfRoot,
  });
}

export function packLooseChaptersToCbz(options: {
  bookshelfRoot: string;
  comicId?: string;
  databasePath?: string;
  extraRoots?: string[];
  mangaConDatabasePath?: string;
}): Promise<PackCbzReport> {
  return invoke<PackCbzReport>("pack_loose_chapters_to_cbz", {
    bookshelfRoot: options.bookshelfRoot,
    comicId: options.comicId,
    databasePath: options.databasePath,
    extraRoots: options.extraRoots ?? [],
    mangaConDatabasePath: options.mangaConDatabasePath,
  });
}

export function peekChapterFirstPage(chapterPath: string): Promise<string | null> {
  return invoke<string | null>("peek_chapter_first_page", { chapterPath });
}

export function getPageThumbnails(options: {
  bookshelfRoot: string;
  pagePaths: string[];
}): Promise<string[]> {
  return invoke<string[]>("get_page_thumbnails", {
    bookshelfRoot: options.bookshelfRoot,
    pagePaths: options.pagePaths,
  });
}

export function saveReadProgress(options: {
  databasePath: string;
  comicId: string;
  chapterId: string;
  page: number;
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("save_read_progress", {
    databasePath: options.databasePath,
    comicId: options.comicId,
    chapterId: options.chapterId,
    page: options.page,
  });
}

export function markChaptersReadUpTo(options: {
  databasePath: string;
  comicId: string;
  chapterId: string;
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("mark_chapters_read_up_to", {
    databasePath: options.databasePath,
    comicId: options.comicId,
    chapterId: options.chapterId,
  });
}

export function updateComicMetadata(options: {
  databasePath: string;
  comicId: string;
  name?: string;
  author?: string;
  tags?: string[];
  seriesStatus?: string;
  writeComicInfo?: boolean;
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("update_comic_metadata", {
    databasePath: options.databasePath,
    comicId: options.comicId,
    name: options.name,
    author: options.author,
    tags: options.tags,
    seriesStatus: options.seriesStatus,
    writeComicInfo: options.writeComicInfo ?? true,
  });
}

export function setComicFavorite(options: {
  databasePath: string;
  comicId: string;
  favorited: boolean;
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("set_comic_favorite", {
    databasePath: options.databasePath,
    comicId: options.comicId,
    favorited: options.favorited,
  });
}

export function setReaderPrefs(options: {
  databasePath: string;
  comicId: string;
  readingDirection: ReadingDirection;
  fitMode: FitMode;
  readMode?: ReadMode;
  spreadOffset?: boolean;
  imageFilter?: ImageFilterPreset | null;
  scrollWidth?: number | null;
}): Promise<LibraryComic | null> {
  const payload: Record<string, unknown> = {
    databasePath: options.databasePath,
    comicId: options.comicId,
    readingDirection: options.readingDirection,
    fitMode: options.fitMode,
    readMode: options.readMode ?? "page",
  };
  if (options.spreadOffset !== undefined) {
    payload.spreadOffset = options.spreadOffset;
  }
  if (options.imageFilter !== undefined) {
    payload.imageFilter =
      options.imageFilter === null ? "" : options.imageFilter;
  }
  if (options.scrollWidth !== undefined) {
    payload.scrollWidth = options.scrollWidth === null ? 0 : options.scrollWidth;
  }
  return invoke<LibraryComic | null>("set_reader_prefs", payload);
}

export function clearReadProgress(options: {
  databasePath: string;
  comicId: string;
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("clear_read_progress", {
    databasePath: options.databasePath,
    comicId: options.comicId,
  });
}

export function pathIsDirectory(path: string): Promise<boolean> {
  return invoke<boolean>("path_is_directory", { path });
}

export function deleteLibraryComic(options: {
  databasePath: string;
  comicId: string;
  bookshelfRoot?: string;
  extraRoots?: string[];
  mangaConDatabasePath?: string;
  deleteFiles?: boolean;
  forcePermanentDelete?: boolean;
}): Promise<DeleteLibraryComicResult> {
  const payload: Record<string, unknown> = {
    databasePath: options.databasePath,
    comicId: options.comicId,
    bookshelfRoot: options.bookshelfRoot,
    extraRoots: options.extraRoots ?? [],
    mangaConDatabasePath: options.mangaConDatabasePath,
    deleteFiles: options.deleteFiles ?? false,
  };
  if (options.forcePermanentDelete !== undefined) {
    payload.forcePermanentDelete = options.forcePermanentDelete;
  }
  return invoke<DeleteLibraryComicResult>("delete_library_comic", payload);
}

export function deleteComic(
  comicId: string,
  bookshelfRoot?: string,
  deleteFiles = false,
  forcePermanentDelete = false,
  extraRoots?: string[],
): Promise<DeleteLibraryComicResult> {
  return invoke<DeleteLibraryComicResult>("delete_comic", {
    bookshelfRoot,
    extraRoots,
    comicId,
    deleteFiles,
    forcePermanentDelete,
  });
}

export function deleteMissingComics(options: {
  databasePath: string;
  expectedIds: string[];
}): Promise<DeleteMissingComicsResult> {
  return invoke<DeleteMissingComicsResult>("delete_missing_comics", {
    databasePath: options.databasePath,
    expectedIds: options.expectedIds,
  });
}

export function databaseStorageStats(options: {
  databasePath: string;
}): Promise<DatabaseStorageStats> {
  return invoke<DatabaseStorageStats>("database_storage_stats", {
    databasePath: options.databasePath,
  });
}

export function compactLibraryDatabase(options: {
  databasePath: string;
}): Promise<DatabaseStorageStats> {
  return invoke<DatabaseStorageStats>("compact_library_database", {
    databasePath: options.databasePath,
  });
}

export function listCoverCandidates(comicDirectory: string): Promise<string[]> {
  return invoke<string[]>("list_cover_candidates", { comicDirectory });
}

export function setComicCover(options: {
  bookshelfRoot: string;
  databasePath: string;
  comicId: string;
  sourcePath: string;
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("set_comic_cover", {
    bookshelfRoot: options.bookshelfRoot,
    databasePath: options.databasePath,
    comicId: options.comicId,
    sourcePath: options.sourcePath,
  });
}

export function pickCoverImageFile(): Promise<string | null> {
  return invoke<string | null>("pick_cover_image_file");
}

export function setComicCoverBytes(options: {
  bookshelfRoot: string;
  databasePath: string;
  comicId: string;
  imageBytes: number[];
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("set_comic_cover_bytes", {
    bookshelfRoot: options.bookshelfRoot,
    databasePath: options.databasePath,
    comicId: options.comicId,
    imageBytes: options.imageBytes,
  });
}

export function libraryCacheStats(options: {
  bookshelfRoot: string;
  extraRoots?: string[];
}): Promise<CacheStats> {
  return invoke<CacheStats>("library_cache_stats", {
    bookshelfRoot: options.bookshelfRoot,
    extraRoots: options.extraRoots ?? [],
  });
}

export function clearLibraryCache(options: {
  bookshelfRoot: string;
  extraRoots?: string[];
}): Promise<CacheStats> {
  return invoke<CacheStats>("clear_library_cache", {
    bookshelfRoot: options.bookshelfRoot,
    extraRoots: options.extraRoots ?? [],
  });
}

export function getAppVersion(): Promise<string> {
  return invoke<string>("get_app_version");
}

export function checkLocalInstallerUpdates(options?: {
  searchPath?: string;
}): Promise<LocalUpdateCheckResult> {
  const searchPath = options?.searchPath?.trim();
  if (searchPath) {
    return invoke<LocalUpdateCheckResult>("check_local_installer_updates", {
      searchPath,
    });
  }
  return invoke<LocalUpdateCheckResult>("check_local_installer_updates");
}

export function openLocalInstaller(path: string): Promise<void> {
  return invoke<void>("open_local_installer", { path });
}

export function installAppUpdate(options: {
  downloadUrl: string;
  fileName: string;
}): Promise<void> {
  return invoke<void>("install_app_update", {
    downloadUrl: options.downloadUrl,
    fileName: options.fileName,
  });
}

export function pickDirectory(): Promise<string | null> {
  return invoke<string | null>("pick_directory");
}

export function openPath(path: string): Promise<void> {
  return invoke<void>("open_path", { path });
}

export function allowAssetRoot(path: string): Promise<void> {
  return invoke<void>("allow_asset_root", { path });
}

export async function listenScanProgress(
  onProgress: (progress: ScanProgress) => void,
): Promise<() => void> {
  return listenEvent("library-scan-progress", onProgress);
}

export async function listenExtractProgress(
  onProgress: (progress: ExtractProgress) => void,
): Promise<() => void> {
  return listenEvent("library-extract-progress", onProgress);
}

export async function listenMangaConWorkerEvent(
  onEvent: (event: MangaConWorkerEvent) => void,
): Promise<() => void> {
  return listenEvent("mangacon-worker-event", onEvent);
}

export async function listenBatchBindProgress(
  onProgress: (progress: BatchBindScanProgress) => void,
): Promise<() => void> {
  return listenEvent("batch-bind-progress", onProgress);
}

export async function listenDiscoverImportProgress(
  onProgress: (progress: DiscoverBatchImportProgress) => void,
): Promise<() => void> {
  return listenEvent("discover-import-progress", onProgress);
}

export interface LanProgress {
  databasePath: string;
  comicId: string;
  comic: LibraryComic;
  chapterId: string;
  pageIndex: number;
}

export async function listenLanProgress(handler: (payload: LanProgress) => void) {
  return listenEvent("lan-progress", handler);
}

export async function listenLibraryFsChanged(
  handler: (payload: LibraryFsChangedPayload) => void,
): Promise<() => void> {
  return listenEvent("library-fs-changed", handler);
}

export async function listenWebpSlimProgress(
  onProgress: (progress: WebpSlimProgress) => void,
): Promise<() => void> {
  return listenEvent("library://webp-slim-progress", onProgress);
}

async function listenEvent<T>(
  event: string,
  onProgress: (payload: T) => void,
): Promise<() => void> {
  try {
    const { listen } = await import("@tauri-apps/api/event");
    return await listen<T>(event, (message) => {
      onProgress(message.payload);
    });
  } catch {
    return () => undefined;
  }
}

export function dismissComicUpdate(options: {
  databasePath: string;
  comicId: string;
}): Promise<LibraryComic | null> {
  return invoke<LibraryComic | null>("dismiss_comic_update", {
    databasePath: options.databasePath,
    comicId: options.comicId,
  });
}

export function dismissAllComicUpdates(options: {
  databasePath: string;
}): Promise<LibraryComic[]> {
  return invoke<LibraryComic[]>("dismiss_all_comic_updates", {
    databasePath: options.databasePath,
  });
}

export function checkSingleMangaUpdate(options: {
  mangaConDatabasePath?: string;
  libraryDatabasePath?: string;
  comicId: string;
  location: string;
}): Promise<SingleMangaRemoteCheckResult> {
  return invoke<SingleMangaRemoteCheckResult>("check_single_manga_update", {
    mangaConDatabasePath: options.mangaConDatabasePath,
    libraryDatabasePath: options.libraryDatabasePath,
    comicId: options.comicId,
    location: options.location,
  });
}

export function syncTargetedLibrary(
  paths: LibraryPaths,
  options?: {
    mangaConDatabasePath?: string;
    targetLocations?: string[];
  },
): Promise<ScanLibraryResult> {
  return invoke<ScanLibraryResult>("sync_targeted_library", {
    bookshelfRoot: paths.bookshelfRoot,
    databasePath: paths.databasePath,
    extraRoots: paths.extraRoots ?? [],
    mangaConDatabasePath: options?.mangaConDatabasePath,
    targetLocations: options?.targetLocations ?? [],
  });
}

export function syncTargetedLibraryDelta(
  targetPaths: string[],
  bookshelfRoot?: string,
  extraRoots?: string[],
): Promise<LibraryDelta> {
  return invoke<LibraryDelta>("sync_targeted_library_delta", {
    bookshelfRoot,
    extraRoots,
    targetPaths,
  });
}

export function recordReadingTelemetry(
  comicId: string,
  chapterId: string,
  newlyReadPages: number,
  durationSeconds: number,
  bookshelfRoot?: string,
): Promise<void> {
  return invoke<void>("record_reading_telemetry", {
    bookshelfRoot,
    comicId,
    chapterId,
    newlyReadPages,
    durationSeconds,
  });
}

export function getDesktopIntegrationPrefs(): Promise<DesktopIntegrationPrefs> {
  return invoke<DesktopIntegrationPrefs>("get_desktop_integration_prefs");
}

export function setDesktopIntegrationPrefs(
  prefs: DesktopIntegrationPrefs,
): Promise<DesktopIntegrationPrefs> {
  return invoke<DesktopIntegrationPrefs>("set_desktop_integration_prefs", {
    prefs,
  });
}

export function getLanServerStatus(): Promise<LanServerStatus> {
  return invoke<LanServerStatus>("get_lan_server_status");
}

export function configureLanServer(
  config: LanServerConfig,
  bookshelfRoot?: string,
  extraRoots?: string[],
): Promise<LanServerStatus> {
  return invoke<LanServerStatus>("configure_lan_server", {
    bookshelfRoot,
    extraRoots,
    config,
  });
}

export function slimComicsToWebpCbz(
  comicIds?: string[],
  bookshelfRoot?: string,
  extraRoots?: string[],
  forcePermanentDelete = false,
  databasePath?: string,
  mangaConDatabasePath?: string,
): Promise<WebpSlimReport> {
  return invoke<WebpSlimReport>("slim_comics_to_webp_cbz", {
    bookshelfRoot,
    extraRoots,
    comicIds,
    forcePermanentDelete,
    databasePath,
    mangaConDatabasePath,
  });
}

export function getMangaConOverview(options?: {
  mangaConDatabasePath?: string;
  executablePath?: string;
  libraryDatabasePath?: string;
  includeLocalGaps?: boolean;
}): Promise<MangaConOverview> {
  return invoke<MangaConOverview>("get_mangacon_overview", {
    mangaConDatabasePath: options?.mangaConDatabasePath,
    executablePath: options?.executablePath,
    libraryDatabasePath: options?.libraryDatabasePath,
    includeLocalGaps: options?.includeLocalGaps ?? false,
  });
}

export function queueMangaConUpdates(options?: {
  mangaConDatabasePath?: string;
  executablePath?: string;
  libraryDatabasePath?: string;
  selectedVolumeIds?: number[];
  includeLocalGaps?: boolean;
  maxUpdates?: number;
  preferNativeWebp?: boolean;
}): Promise<QueueMangaConUpdatesCommandResult> {
  return invoke<QueueMangaConUpdatesCommandResult>("queue_mangacon_updates", {
    mangaConDatabasePath: options?.mangaConDatabasePath,
    executablePath: options?.executablePath,
    libraryDatabasePath: options?.libraryDatabasePath,
    selectedVolumeIds: options?.selectedVolumeIds,
    includeLocalGaps: options?.includeLocalGaps ?? false,
    maxUpdates: options?.maxUpdates,
    preferNativeWebp: options?.preferNativeWebp,
  });
}

export function repairMangaConFailedTasks(options?: {
  mangaConDatabasePath?: string;
  executablePath?: string;
  maxTasks?: number;
}): Promise<RepairMangaConFailedTasksCommandResult> {
  return invoke<RepairMangaConFailedTasksCommandResult>(
    "repair_mangacon_failed_tasks",
    {
      mangaConDatabasePath: options?.mangaConDatabasePath,
      executablePath: options?.executablePath,
      maxTasks: options?.maxTasks,
    },
  );
}

export function resumeMangaConUnfinishedTasks(options?: {
  mangaConDatabasePath?: string;
  executablePath?: string;
}): Promise<ResumeMangaConUnfinishedTasksCommandResult> {
  return invoke<ResumeMangaConUnfinishedTasksCommandResult>(
    "resume_mangacon_unfinished_tasks",
    {
      mangaConDatabasePath: options?.mangaConDatabasePath,
      executablePath: options?.executablePath,
    },
  );
}

export function clearMangaConFinishedTasks(options?: {
  mangaConDatabasePath?: string;
}): Promise<ClearMangaConFinishedTasksResult> {
  return invoke<ClearMangaConFinishedTasksResult>(
    "clear_mangacon_finished_tasks",
    {
      mangaConDatabasePath: options?.mangaConDatabasePath,
    },
  );
}

export function setMangaConWebpToPng(options: {
  mangaConDatabasePath?: string;
  enabled: boolean;
}): Promise<boolean> {
  return invoke<boolean>("set_mangacon_webp_to_png", {
    mangaConDatabasePath: options.mangaConDatabasePath,
    enabled: options.enabled,
  });
}

export function launchMangaConApp(options?: {
  mangaConDatabasePath?: string;
  automatic?: boolean;
  executablePath?: string;
}): Promise<{ pid: number }> {
  return invoke<{ pid: number }>("launch_mangacon_app", {
    mangaConDatabasePath: options?.mangaConDatabasePath,
    automatic: options?.automatic,
    executablePath: options?.executablePath,
  });
}

export function stopMangaConApp(): Promise<void> {
  return invoke<void>("stop_mangacon_app");
}

export function parseMangaConUrl(options: {
  url: string;
  mangaConDatabasePath?: string;
  libraryDatabasePath?: string;
}): Promise<ParsedMangaUrlResult> {
  return invoke<ParsedMangaUrlResult>("parse_mangacon_url", {
    url: options.url,
    mangaConDatabasePath: options.mangaConDatabasePath,
    libraryDatabasePath: options.libraryDatabasePath,
  });
}

export function importMangaConUrl(options: {
  mangaConDatabasePath?: string;
  executablePath?: string;
  request: ImportMangaConUrlRequest;
}): Promise<ImportMangaConUrlCommandResult> {
  return invoke<ImportMangaConUrlCommandResult>("import_mangacon_url", {
    mangaConDatabasePath: options.mangaConDatabasePath,
    executablePath: options.executablePath,
    request: options.request,
  });
}

export function discoverOnlineCatalog(options: {
  bookshelfRoot?: string;
  libraryDatabasePath?: string;
  mangaConDatabasePath?: string;
  query: DiscoverQuery;
}): Promise<DiscoverCatalogResponse> {
  return invoke<DiscoverCatalogResponse>("discover_online_catalog", {
    bookshelfRoot: options.bookshelfRoot,
    libraryDatabasePath: options.libraryDatabasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
    query: options.query,
  });
}

export function quickImportDiscoverManga(options: {
  bookshelfRoot?: string;
  libraryDatabasePath?: string;
  mangaConDatabasePath?: string;
  request: QuickImportDiscoverRequest;
}): Promise<QuickImportDiscoverResult> {
  return invoke<QuickImportDiscoverResult>("quick_import_discover_manga", {
    bookshelfRoot: options.bookshelfRoot,
    libraryDatabasePath: options.libraryDatabasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
    request: options.request,
  });
}

export function batchImportDiscoverMangas(options: {
  bookshelfRoot?: string;
  libraryDatabasePath?: string;
  mangaConDatabasePath?: string;
  request: BatchImportDiscoverRequest;
}): Promise<BatchImportDiscoverResult> {
  return invoke<BatchImportDiscoverResult>("batch_import_discover_mangas", {
    bookshelfRoot: options.bookshelfRoot,
    libraryDatabasePath: options.libraryDatabasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
    request: options.request,
  });
}

export function cancelMangaConTasks(options: {
  mangaConDatabasePath?: string;
  taskIds?: number[];
  uri?: string;
}): Promise<CancelMangaConTasksResult> {
  return invoke<CancelMangaConTasksResult>("cancel_mangacon_tasks", {
    mangaConDatabasePath: options.mangaConDatabasePath,
    taskIds: options.taskIds,
    uri: options.uri,
  });
}

export function prioritizeMangaConManga(options: {
  mangaConDatabasePath?: string;
  uri: string;
}): Promise<number> {
  return invoke<number>("prioritize_mangacon_manga", {
    mangaConDatabasePath: options.mangaConDatabasePath,
    uri: options.uri,
  });
}

export function scanLibraryFull(paths: LibraryPaths): Promise<ScanLibraryResult> {
  return invoke<ScanLibraryResult>("scan_library", {
    bookshelfRoot: paths.bookshelfRoot,
    databasePath: paths.databasePath,
    extraRoots: paths.extraRoots ?? [],
    fullScan: true,
  });
}

export function scanMangaDuplicates(options: {
  bookshelfRoot: string;
  databasePath: string;
  mangaConDatabasePath?: string;
}): Promise<DuplicateScanReport> {
  return invoke<DuplicateScanReport>("scan_manga_duplicates", {
    bookshelfRoot: options.bookshelfRoot,
    databasePath: options.databasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
  });
}

export function executeMangaDeduplicate(options: {
  bookshelfRoot: string;
  databasePath: string;
  mangaConDatabasePath?: string;
  request: ExecuteDeduplicateRequest;
}): Promise<ExecuteDeduplicateResult> {
  return invoke<ExecuteDeduplicateResult>("execute_manga_deduplicate", {
    bookshelfRoot: options.bookshelfRoot,
    databasePath: options.databasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
    request: options.request,
  });
}

export function getMangaBatchBindState(options: {
  databasePath: string;
  mangaConDatabasePath?: string;
}): Promise<BatchBindStateReport> {
  return invoke<BatchBindStateReport>("get_manga_batch_bind_state", {
    databasePath: options.databasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
  });
}

export function startMangaBatchBindScan(options: {
  databasePath: string;
  mangaConDatabasePath?: string;
  onlyUnscanned?: boolean;
  skipDoujinOneshots?: boolean;
  limit?: number;
}): Promise<BatchBindScanProgress> {
  return invoke<BatchBindScanProgress>("start_manga_batch_bind_scan", {
    databasePath: options.databasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
    onlyUnscanned: options.onlyUnscanned ?? true,
    skipDoujinOneshots: options.skipDoujinOneshots ?? true,
    limit: options.limit,
  });
}

export function stopMangaBatchBindScan(): Promise<void> {
  return invoke<void>("stop_manga_batch_bind_scan");
}

export function applyMangaBatchBind(options: {
  bookshelfRoot: string;
  databasePath: string;
  mangaConDatabasePath?: string;
  request: ApplyBatchBindRequest;
}): Promise<ApplyBatchBindResult> {
  return invoke<ApplyBatchBindResult>("apply_manga_batch_bind", {
    bookshelfRoot: options.bookshelfRoot,
    databasePath: options.databasePath,
    mangaConDatabasePath: options.mangaConDatabasePath,
    request: options.request,
  });
}

export function getMangaNetworkProxyConfig(): Promise<NetworkProxyConfig> {
  return invoke<NetworkProxyConfig>("get_manga_network_proxy_config");
}

export function setMangaNetworkProxyConfig(options: {
  mode: NetworkProxyMode;
  customUrl: string;
}): Promise<NetworkProxyConfig> {
  return invoke<NetworkProxyConfig>("set_manga_network_proxy_config", {
    mode: options.mode,
    customUrl: options.customUrl,
  });
}

export function checkMangaNetworkConnectivity(): Promise<NetworkConnectivityReport> {
  return invoke<NetworkConnectivityReport>("check_manga_network_connectivity");
}

export function getMangaConUpdatePolicy(options?: {
  mangaConDatabasePath?: string;
}): Promise<MangaConUpdatePolicy> {
  return invoke<MangaConUpdatePolicy>("get_mangacon_update_policy", {
    mangaConDatabasePath: options?.mangaConDatabasePath,
  });
}

export function setMangaConUpdatePolicy(options: {
  mangaConDatabasePath?: string;
  offlineMode: boolean;
  skipTankobonAutoUpdate: boolean;
  autoPackCbz?: boolean;
}): Promise<MangaConUpdatePolicy> {
  const payload: Record<string, unknown> = {
    mangaConDatabasePath: options.mangaConDatabasePath,
    offlineMode: options.offlineMode,
    skipTankobonAutoUpdate: options.skipTankobonAutoUpdate,
  };
  if (options.autoPackCbz !== undefined) {
    payload.autoPackCbz = options.autoPackCbz;
  }
  return invoke<MangaConUpdatePolicy>("set_mangacon_update_policy", payload);
}

export function listBookmarks(options: {
  databasePath: string;
  comicId: string;
}): Promise<PageBookmark[]> {
  return invoke<PageBookmark[]>("list_bookmarks", {
    databasePath: options.databasePath,
    comicId: options.comicId,
  });
}

export function toggleBookmark(options: {
  databasePath: string;
  comicId: string;
  chapterId: string;
  chapterTitle: string;
  pageIndex: number;
  note?: string;
}): Promise<PageBookmark[]> {
  return invoke<PageBookmark[]>("toggle_bookmark", {
    databasePath: options.databasePath,
    comicId: options.comicId,
    chapterId: options.chapterId,
    chapterTitle: options.chapterTitle,
    pageIndex: options.pageIndex,
    note: options.note,
  });
}

export function listCollections(options: {
  databasePath: string;
}): Promise<ComicCollection[]> {
  return invoke<ComicCollection[]>("list_collections", {
    databasePath: options.databasePath,
  });
}

export function createCollection(options: {
  databasePath: string;
  name: string;
}): Promise<ComicCollection> {
  return invoke<ComicCollection>("create_collection", {
    databasePath: options.databasePath,
    name: options.name,
  });
}

export function renameCollection(options: {
  databasePath: string;
  collectionId: string;
  name: string;
}): Promise<ComicCollection> {
  return invoke<ComicCollection>("rename_collection", {
    databasePath: options.databasePath,
    collectionId: options.collectionId,
    name: options.name,
  });
}

export function reorderCollections(options: {
  databasePath: string;
  collectionIds: string[];
}): Promise<ComicCollection[]> {
  return invoke<ComicCollection[]>("reorder_collections", {
    databasePath: options.databasePath,
    collectionIds: options.collectionIds,
  });
}

export function deleteCollection(options: {
  databasePath: string;
  collectionId: string;
}): Promise<void> {
  return invoke<void>("delete_collection", {
    databasePath: options.databasePath,
    collectionId: options.collectionId,
  });
}

export function updateCollectionComics(options: {
  databasePath: string;
  collectionId: string;
  comicIds: string[];
  add: boolean;
}): Promise<LibraryComic[]> {
  return invoke<LibraryComic[]>("update_collection_comics", {
    databasePath: options.databasePath,
    collectionId: options.collectionId,
    comicIds: options.comicIds,
    add: options.add,
  });
}

export function batchUpdateComics(options: {
  databasePath: string;
  comicIds: string[];
  favorited?: boolean;
  addTags?: string[];
  seriesStatus?: string;
}): Promise<LibraryComic[]> {
  return invoke<LibraryComic[]>("batch_update_comics", {
    databasePath: options.databasePath,
    comicIds: options.comicIds,
    favorited: options.favorited,
    addTags: options.addTags,
    seriesStatus: options.seriesStatus,
  });
}

export function getReadingInsights(options: {
  databasePath: string;
  limit?: number;
}): Promise<ReadingInsights> {
  return invoke<ReadingInsights>("get_reading_insights", {
    databasePath: options.databasePath,
    limit: options.limit,
  });
}

export function exportLibraryBackup(options: {
  databasePath: string;
  outputPath?: string;
}): Promise<LibraryBackupExportReport | null> {
  return invoke<LibraryBackupExportReport | null>("export_library_backup", {
    databasePath: options.databasePath,
    outputPath: options.outputPath,
  });
}

export function importLibraryBackup(options: {
  databasePath: string;
  inputPath?: string;
}): Promise<LibraryBackupImportReport | null> {
  return invoke<LibraryBackupImportReport | null>("import_library_backup", {
    databasePath: options.databasePath,
    inputPath: options.inputPath,
  });
}
