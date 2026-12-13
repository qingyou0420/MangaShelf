export type ScanStatus = "pending" | "missing" | "matched" | "imported" | "error";
export type ReadingDirection = "ltr" | "rtl";
export type FitMode = "width" | "height" | "contain" | "original";
export type ReadMode = "page" | "scroll" | "spread";
export type ChapterKind = "regular" | "volume" | "machine_translation" | "other";
export type SeriesStatus = "ongoing" | "completed";

export interface LibraryPaths {
  bookshelfRoot: string;
  databasePath: string;
  extraRoots?: string[];
}

export interface LibraryComic {
  id: string;
  name: string;
  location: string;
  sourceUri?: string | null;
  seriesStatus?: SeriesStatus | null;
  author?: string | null;
  tags: string[];
  localPath?: string;
  coverPath?: string | null;
  chapterCount: number;
  imageCount: number;
  latestChapterTitle?: string | null;
  readProgressPage: number;
  lastReadChapterId?: string | null;
  lastReadChapterTitle?: string | null;
  lastReadAt?: string | null;
  lastReadChapterOrdinal?: number | null;
  lastReadChapterPages?: number;
  scanStatus: ScanStatus;
  favorited: boolean;
  readingDirection: ReadingDirection;
  fitMode: FitMode;
  readMode?: ReadMode;
  spreadOffset?: boolean;
  imageFilter?: ImageFilterPreset | null;
  scrollWidth?: number | null;
  prefsCustomized?: boolean;
  shelfUpdatedAt?: string | null;
  shelfUpdateNote?: string | null;
  updatedAt?: string | null;
  bookmarkCount?: number;
  collectionIds?: string[];
}

export interface ChapterPageMeta {
  src: string;
  width?: number | null;
  height?: number | null;
}

export interface PackCbzReport {
  packedComics: number;
  packedChapters: number;
  skippedActiveChapters: number;
  skippedMixedChapters?: number;
}

export type ImageFilterPreset = "none" | "warm" | "contrast";

export interface PageBookmark {
  id: number;
  comicId: string;
  chapterId: string;
  chapterTitle: string;
  pageIndex: number;
  note?: string | null;
  createdAt: string;
}

export interface ComicCollection {
  id: string;
  name: string;
  sortOrder: number;
  comicCount: number;
  createdAt: string;
}

export interface MangaConUpdatePolicy {
  offlineMode: boolean;
  skipTankobonAutoUpdate: boolean;
  autoPackCbz?: boolean;
}

export interface LocalChapter {
  id: string;
  comicId: string;
  title: string;
  path: string;
  ordinal?: number;
  pageCount: number;
  readProgressPage: number;
  specialKind: ChapterKind;
  isUpdated?: boolean;
}

export interface LoadLibraryResult {
  databasePath: string;
  bookshelfRoot: string;
  comics: LibraryComic[];
  baselineCompleted?: boolean;
}

export interface ScanLibraryResult {
  scanned: number;
  added: number;
  updated: number;
  unchanged?: number;
  missing: number;
  failed?: number;
  failedItems?: Array<{ title: string; error: string }>;
  databasePath: string;
  bookshelfRoot: string;
  comics: LibraryComic[];
  baselineCompleted?: boolean;
  establishedBaseline?: boolean;
}

export interface ScanProgress {
  scanned: number;
  total: number;
  currentTitle: string;
}

export interface ExtractProgress {
  current: number;
  total: number;
}

export interface CacheStats {
  bytes: number;
  folders: number;
  freedBytes: number;
  extractBytes?: number;
  pageThumbsBytes?: number;
  remoteCoversBytes?: number;
  dedupTrashBytes?: number;
}

export interface DatabaseStorageStats {
  fileBytes: number;
  freeBytes: number;
  freedBytes: number;
}

export interface DeleteMissingComicsResult {
  deleted: number;
  comics: LibraryComic[];
}

export interface DeleteLibraryComicResult {
  deletedDiskFiles: boolean;
  deletedDiskPath?: string | null;
  removedMangaconEntries: number;
  cancelledTasks: number;
}

export interface ReaderDefaults {
  readingDirection: ReadingDirection;
  fitMode: FitMode;
  readMode: ReadMode;
}

export interface LibraryViewPrefs {
  filter:
    | "all"
    | "updated"
    | "favorited"
    | "recent"
    | "reading"
    | "completed"
    | "missing";
  sort: "name" | "recent" | "chapters" | "updated";
  sortDesc: boolean;
  query: string;
  collectionId?: string | null;
}

export interface LocalInstallerPackage {
  path: string;
  fileName: string;
  version: string;
  isNewer: boolean;
}

export interface LocalUpdateCheckResult {
  currentVersion: string;
  hasUpdate: boolean;
  latest?: LocalInstallerPackage | null;
  packages: LocalInstallerPackage[];
  searchedDirs: string[];
}

export interface MangaConUpdateItem {
  mangaId: number;
  volumeId: number;
  mangaName: string;
  uri: string;
  sourceLabel: string;
  volumeKey: string;
  chapterTitle: string;
  location: string;
  isGap: boolean;
}

export interface MangaConTaskItem {
  taskId: number;
  uri: string;
  volumeKey: string;
  location: string;
  mangaLocation: string;
  chapterTitle: string;
  status: "active" | "failed" | "finished";
  errors: number;
  orderIndex?: number | null;
  downloadedPages?: number | null;
  totalPages?: number | null;
}

export interface MangaConTaskStatus {
  totalTasks: number;
  activeTasks: number;
  failedTasks: number;
  finishedTasks: number;
  totalErrors: number;
  continueLastSessionTasks?: boolean | null;
  continueLastSessionTasksValue?: string | null;
  lastErrorMessage?: string | null;
  pausedSources?: string[];
  recentTasks: MangaConTaskItem[];
  affectedLocations: string[];
  recentlyFinishedLocations?: string[];
}

export interface NativeUpdateCheckProgress {
  checkedCount: number;
  totalCount: number;
  currentMangaName: string;
  newChaptersFound: number;
}

export interface MangaConOverview {
  workerEpoch?: number;
  available: boolean;
  executableAvailable: boolean;
  databasePath: string;
  executablePath: string;
  downloadFolder?: string | null;
  webpToPng: boolean;
  isProcessRunning: boolean;
  updateCheckProgress?: NativeUpdateCheckProgress | null;
  totalTrackedMangas: number;
  maxUpdateTick: number;
  pendingUpdates: MangaConUpdateItem[];
  localGapsCount: number;
  localGaps: MangaConUpdateItem[];
  taskStatus: MangaConTaskStatus;
}

export interface NativeTaskProgress {
  taskId: number;
  downloadedPages: number;
  totalPages: number;
}

export interface MangaConWorkerEvent {
  databasePath?: string;
  workerEpoch?: number;
  kind:
    | "task-progress"
    | "task-completed"
    | "downloader-finished"
    | "update-check-progress"
    | "update-check-finished"
    | string;
  taskProgress?: NativeTaskProgress | null;
  updateCheckProgress?: NativeUpdateCheckProgress | null;
  isRunning: boolean;
  lastError?: string | null;
}

export interface ContinueDownloadConfirmResult {
  found: boolean;
  clicked: boolean;
  dialogTitle?: string | null;
}

export interface QueueMangaConUpdatesCommandResult {
  backupPath: string;
  totalUpdates: number;
  queued: number;
  skippedExisting: number;
  clearedUpdateMarkers: number;
  launched: boolean;
  launchPid?: number | null;
  confirm: ContinueDownloadConfirmResult;
  affectedLocations: string[];
}

export interface RepairMangaConFailedTasksCommandResult {
  backupPath: string;
  totalFailed: number;
  requeued: number;
  launched: boolean;
  launchPid?: number | null;
  confirm: ContinueDownloadConfirmResult;
  affectedLocations: string[];
}

export interface ResumeMangaConUnfinishedTasksCommandResult {
  backupPath: string;
  totalUnfinished: number;
  resumeConfigured: boolean;
  launched: boolean;
  launchPid?: number | null;
  confirm: ContinueDownloadConfirmResult;
  affectedLocations: string[];
}

export interface ClearMangaConFinishedTasksResult {
  cleared: number;
  affectedLocations: string[];
}

export interface ParsedMangaVolume {
  key: string;
  title: string;
  alreadyDownloaded: boolean;
  alreadyQueued: boolean;
}

export interface ParsedMangaSection {
  name?: string | null;
  volumes: ParsedMangaVolume[];
}

export type DedupeStatus =
  | "new"
  | "inQueue"
  | "inLibrary"
  | "suspectedDuplicate";

export interface DedupeMatchInfo {
  status: DedupeStatus;
  matchedComicId?: string | null;
  matchedTitle?: string | null;
  matchedLocation?: string | null;
  matchedUri?: string | null;
  matchedChapterCount: number;
  similarity?: number | null;
  reason?: string | null;
}

export interface SimilarLibraryMatch {
  comicId?: string | null;
  title: string;
  location: string;
  uri?: string | null;
  chapterCount: number;
  inActiveQueue: boolean;
  similarity: number;
  reason: string;
}

export interface ParsedMangaUrlResult {
  uri: string;
  sourceKey: string;
  sourceLabel: string;
  mangaKey: string;
  domain?: string | null;
  canonicalUrl: string;
  name: string;
  aliases?: string[];
  location: string;
  authors: string[];
  finished?: boolean | null;
  coverUrl?: string | null;
  coverDataUrl?: string | null;
  lastUpdate?: string | null;
  alreadyInFavorites: boolean;
  existingMangaId?: number | null;
  totalChapters: number;
  downloadedChapters: number;
  sections: ParsedMangaSection[];
  dedupeMatch?: DedupeMatchInfo | null;
  similarMatches?: SimilarLibraryMatch[];
}

export interface ImportMangaConVolumeInput {
  key: string;
  title: string;
}

export interface ImportMangaConSectionInput {
  name?: string | null;
  volumes: ImportMangaConVolumeInput[];
}

export interface ImportMangaConUrlRequest {
  uri: string;
  name: string;
  domain?: string | null;
  location?: string | null;
  authors: string[];
  finished?: boolean | null;
  coverUrl?: string | null;
  canonicalUrl?: string | null;
  sections: ImportMangaConSectionInput[];
  selectedVolumeKeys: string[];
  addToFavorites: boolean;
  preferNativeWebp?: boolean | null;
  libraryDatabasePath?: string | null;
  favoriteInLibrary?: boolean | null;
  collectionId?: string | null;
  tags?: string[] | null;
  skipBackup?: boolean | null;
}

export interface ImportMangaConUrlCommandResult {
  backupPath: string;
  mangaId?: number | null;
  uri: string;
  name: string;
  location: string;
  addedToFavorites: boolean;
  totalVolumesSaved: number;
  queued: number;
  skippedExisting: number;
  launched: boolean;
  launchPid?: number | null;
  confirm: ContinueDownloadConfirmResult;
  affectedLocations: string[];
  libraryComicId?: string | null;
}

export type DiscoverMode = "ranking" | "latest" | "category" | "search";
export type DiscoverSourceFilter = "all" | "cp" | "mhg";

export interface DiscoverQuery {
  mode: DiscoverMode;
  source: DiscoverSourceFilter;
  keyword?: string;
  region?: string;
  theme?: string;
  status?: string;
  page: number;
  hideExisting: boolean;
}

export interface DiscoverSourceVariant {
  uri: string;
  sourceKey: string;
  sourceLabel: string;
  canonicalUrl: string;
  latestHint?: string | null;
  finished?: boolean | null;
  coverUrl?: string | null;
}

export interface DiscoverComicItem {
  uri: string;
  sourceKey: string;
  sourceLabel: string;
  canonicalUrl: string;
  name: string;
  aliases: string[];
  authors: string[];
  coverUrl?: string | null;
  coverLocalPath?: string | null;
  latestHint?: string | null;
  finished?: boolean | null;
  popularity?: number | null;
  sources: DiscoverSourceVariant[];
  dedupe: DedupeMatchInfo;
  similarMatches?: SimilarLibraryMatch[];
}

export interface DiscoverCatalogResponse {
  items: DiscoverComicItem[];
  page: number;
  hasMore: boolean;
  totalBeforeFilter: number;
  hiddenDuplicateCount: number;
  siteWarnings: string[];
}

export interface QuickImportDiscoverRequest {
  uri: string;
  name?: string | null;
  canonicalUrl?: string | null;
  coverUrl?: string | null;
  collectionId?: string | null;
  favoriteInLibrary?: boolean | null;
  chapterMode?: "all" | "track_only";
  preferNativeWebp?: boolean | null;
  forceDuplicate?: boolean | null;
}

export interface QuickImportDiscoverResult {
  status:
    | "imported"
    | "duplicate_skipped"
    | "needs_confirmation"
    | "error"
    | string;
  uri: string;
  name: string;
  location?: string | null;
  comicId?: string | null;
  queued: number;
  totalChapters: number;
  skippedExisting: number;
  launched: boolean;
  dedupeMatch?: DedupeMatchInfo | null;
  similarMatches?: SimilarLibraryMatch[];
  message: string;
}

export interface BatchImportDiscoverItemInput {
  uri: string;
  name?: string | null;
  canonicalUrl?: string | null;
  coverUrl?: string | null;
}

export interface BatchImportDiscoverRequest {
  items: BatchImportDiscoverItemInput[];
  collectionId?: string | null;
  favoriteInLibrary?: boolean | null;
  chapterMode?: "all" | "track_only";
  preferNativeWebp?: boolean | null;
  forceDuplicate?: boolean | null;
}

export interface DiscoverBatchImportProgress {
  current: number;
  total: number;
  currentTitle: string;
  imported: number;
  duplicateSkipped: number;
  failed: number;
}

export interface BatchImportDiscoverResult {
  backupPath?: string | null;
  totalRequested: number;
  importedCount: number;
  duplicateSkippedCount: number;
  failedCount: number;
  totalChaptersQueued: number;
  launched: boolean;
  results: QuickImportDiscoverResult[];
  affectedLocations: string[];
}

export interface CancelMangaConTasksResult {
  cancelled: number;
  affectedLocations: string[];
}

export interface SingleMangaRemoteCheckResult {
  mangaId?: number | null;
  uri: string;
  sourceLabel?: string;
  name?: string;
  location?: string;
  authors: string[];
  finished?: boolean | null;
  latestRemoteChapter?: string | null;
  newChaptersFound: number;
  queued?: number;
  queuedChapters?: number;
  launched?: boolean;
  affectedLocations?: string[];
}

export interface DuplicateMemberInfo {
  comicId: string;
  name: string;
  location: string;
  localPath?: string | null;
  onDisk: boolean;
  trackedInMangacon: boolean;
  mangaConId?: number | null;
  sourceUri?: string | null;
  sourceLabel: string;
  authors: string[];
  favorited: boolean;
  chapterCount: number;
  regularChapterCount: number;
  tankobonCount: number;
  maxRegularOrdinal?: number | null;
  latestChapterTitle?: string | null;
  imageCount: number;
  sampledWidth: number;
  sampledHeight: number;
  avgPageKb: number;
  imageFormat?: string | null;
  qualityLabel: string;
  score: number;
}

export interface DuplicateGroup {
  groupId: string;
  canonicalTitle: string;
  confidence: number;
  matchReason: string;
  recommendedWinnerId: string;
  recommendedRemoteUri?: string | null;
  winnerReason: string;
  members: DuplicateMemberInfo[];
}

export interface DuplicateScanReport {
  groups: DuplicateGroup[];
  trashDirPath: string;
  trashedFolderCount: number;
}

export interface DeduplicateGroupPlan {
  groupId: string;
  winnerComicId: string;
  loserComicIds: string[];
  preferredRemoteUri?: string | null;
}

export interface ExecuteDeduplicateRequest {
  plans: DeduplicateGroupPlan[];
  moveLoserFoldersToTrash: boolean;
  mergeMissingChapters: boolean;
}

export interface ExecuteDeduplicateResult {
  backupPath?: string | null;
  groupsProcessed: number;
  removedMangaconEntries: number;
  removedLibraryComics: number;
  movedFoldersToTrash: number;
  rescuedChapters: number;
  reboundWinners: number;
  trashDirPath: string;
  trashMoveErrors?: string[];
  affectedLocations: string[];
}

export interface RemoteBindCandidate {
  uri: string;
  sourceKey: string;
  sourceLabel: string;
  name: string;
  aliases: string[];
  authors: string[];
  finished?: boolean | null;
  totalChapters: number;
  regularChapterCount: number;
  tankobonCount: number;
  maxRegularOrdinal?: number | null;
  latestChapter?: string | null;
  coverUrl?: string | null;
  similarity: number;
  qualityTierNote: string;
  score: number;
}

export interface UnlinkedComicBindItem {
  comicId: string;
  name: string;
  location: string;
  localChapterCount: number;
  latestLocalChapter?: string | null;
  isLikelyDoujinOrOneshot: boolean;
  scanState: string;
  recommendedUri?: string | null;
  selectionReason?: string | null;
  confidence: number;
  duplicateTrackedName?: string | null;
  duplicateTrackedUri?: string | null;
  cpCandidate?: RemoteBindCandidate | null;
  mhgCandidate?: RemoteBindCandidate | null;
  errorMessage?: string | null;
  partialSites?: boolean;
}

export interface BatchBindScanProgress {
  running: boolean;
  scannedCount: number;
  totalCount: number;
  matchedCount: number;
  currentComicName: string;
  siteWarning?: string | null;
}

export interface BatchBindStateReport {
  totalUnlinked: number;
  matchedReadyCount: number;
  duplicateOfTrackedCount: number;
  unscannedCount: number;
  noMatchCount: number;
  partialCount?: number;
  progress: BatchBindScanProgress;
  items: UnlinkedComicBindItem[];
}

export interface BatchBindSelection {
  comicId: string;
  location: string;
  targetUri: string;
}

export interface ApplyBatchBindRequest {
  selections: BatchBindSelection[];
  queueNewRemoteChapters: boolean;
}

export interface ApplyBatchBindResult {
  backupPath: string;
  boundCount: number;
  failedCount: number;
  newRemoteChaptersMarked: number;
  queuedTasks: number;
  launchedDownloader: boolean;
  affectedLocations: string[];
  errors: string[];
}

export type NetworkProxyMode = "system" | "custom" | "direct";

export interface NetworkProxyConfig {
  mode: NetworkProxyMode;
  customUrl: string;
}

export interface SourceProbeItem {
  key: string;
  label: string;
  host: string;
  reachable: boolean;
  latencyMs?: number | null;
  detail: string;
}

export interface NetworkConnectivityReport {
  proxyMode: string;
  customProxyUrl: string;
  effectiveProxyUrl?: string | null;
  egressIp?: string | null;
  egressRegion?: string | null;
  sources: SourceProbeItem[];
  diagnosticHint?: string | null;
}

export const RECYCLE_BIN_UNAVAILABLE_PREFIX = "RECYCLE_BIN_UNAVAILABLE:";

export interface LibraryDelta {
  failedItems?: { title: string; error: string }[];
  upserted: LibraryComic[];
  deletedIds: string[];
  scanned: number;
  updated: number;
  missing: number;
}

export interface LibraryFsChangedPayload {
  changedPaths: string[];
}

export interface DesktopIntegrationPrefs {
  closeToTray: boolean;
  autoStart: boolean;
  startMinimizedToTray: boolean;
}

export interface LanServerConfig {
  enabled: boolean;
  port: number;
  pin?: string | null;
  allowProgressSync: boolean;
}

export interface LanServerStatus {
  running: boolean;
  waitingForLibrary?: boolean;
  port: number;
  pinEnabled: boolean;
  pin?: string | null;
  allowProgressSync: boolean;
  urls: string[];
  opdsUrls: string[];
  lastError?: string | null;
}

export interface WebpSlimProgress {
  current: number;
  total: number;
  comicTitle: string;
  chapterTitle: string;
  savedBytes: number;
}

export interface WebpSlimReport {
  convertedChapters: number;
  skippedMixedChapters?: number;
  skippedChapters: number;
  failedChapters: number;
  bytesBefore: number;
  bytesAfter: number;
  savedBytes: number;
}

export interface ReadingHistoryEntry {
  id: number;
  comicId: string;
  comicName: string;
  coverPath?: string | null;
  chapterId: string;
  chapterTitle: string;
  pageIndex: number;
  totalPages: number;
  readAt: string;
}

export interface AuthorStatEntry {
  author: string;
  comicCount: number;
  readComicCount: number;
}

export interface TagStatEntry {
  tag: string;
  comicCount: number;
}

export interface DailyReadBucket {
  date: string;
  chaptersTouched: number;
  pagesRead: number;
  readingSeconds?: number;
}

export type DailyReadingPoint = DailyReadBucket;

export interface ReadingInsights {
  totalComics: number;
  completedComics: number;
  readingComics: number;
  unreadComics: number;
  favoritedComics: number;
  totalChapters: number;
  readChapters: number;
  totalBookmarks: number;
  totalReadingSeconds?: number;
  weekReadingSeconds?: number;
  monthReadingSeconds?: number;
  recentHistory: ReadingHistoryEntry[];
  topAuthors: AuthorStatEntry[];
  topTags: TagStatEntry[];
  dailyActivity: DailyReadBucket[];
}

export interface LibraryBackupExportReport {
  filePath: string;
  comicCount: number;
  collectionCount: number;
  bookmarkCount: number;
}

export interface LibraryBackupImportReport {
  restoredComics: number;
  restoredCollections: number;
  restoredBookmarks: number;
  skippedChapterRecords?: number;
}
