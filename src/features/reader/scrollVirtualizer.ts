import type {
  ChapterPageMeta,
  FitMode,
  ImageFilterPreset,
  LibraryComic,
  ReadMode,
  ReaderDefaults,
  ReadingDirection,
} from "../../lib/types";

export type ScrollWidth = "narrow" | "normal" | "wide" | "full";
export type AutoPlaySpeed = 1 | 1.5 | 2 | 3;

export const AUTO_PLAY_SPEEDS: readonly AutoPlaySpeed[] = [1, 1.5, 2, 3];
export const DEFAULT_ESTIMATED_PAGE_HEIGHT = 900;

const SCROLL_WIDTH_PCT: Record<ScrollWidth, number> = {
  narrow: 55,
  normal: 70,
  wide: 86,
  full: 100,
};

const SCROLL_WIDTH_MAX_PX: Record<ScrollWidth, number> = {
  narrow: 720,
  normal: 920,
  wide: 1180,
  full: 1200,
};

const WEBTOON_HINT_RE =
  /韩漫|韓漫|条漫|條漫|长条|長條|竖屏|豎屏|彩漫|webtoon|manhwa/i;
const JAPANESE_RTL_HINT_RE = /日漫|日本漫画|日本漫畫|右开|右開/i;

export function scrollWidthPresetToNumber(preset: ScrollWidth): number {
  return SCROLL_WIDTH_PCT[preset];
}

export function parseScrollWidthPref(
  value: number | null | undefined,
  fallbackPreset: ScrollWidth,
): { preset: ScrollWidth; customPct: number | null } {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return { preset: fallbackPreset, customPct: null };
  }
  const rounded = Math.round(value);
  if (rounded === SCROLL_WIDTH_PCT.narrow) {
    return { preset: "narrow", customPct: null };
  }
  if (rounded === SCROLL_WIDTH_PCT.normal) {
    return { preset: "normal", customPct: null };
  }
  if (rounded === SCROLL_WIDTH_PCT.wide) {
    return { preset: "wide", customPct: null };
  }
  if (rounded === SCROLL_WIDTH_PCT.full) {
    return { preset: "full", customPct: null };
  }
  if (rounded >= 35 && rounded <= 100) {
    return { preset: fallbackPreset, customPct: rounded };
  }
  // Gracefully map pixel values (> 100) to nearest preset
  if (rounded <= 780) {
    return { preset: "narrow", customPct: null };
  }
  if (rounded <= 1040) {
    return { preset: "normal", customPct: null };
  }
  if (rounded <= 1300) {
    return { preset: "wide", customPct: null };
  }
  return { preset: "full", customPct: null };
}

export function resolveScrollColumnWidth(
  stageWidth: number,
  scrollWidth: ScrollWidth,
  scrollCustomWidthPct: number | null,
  fitMode: FitMode,
): number {
  const maxPx = SCROLL_WIDTH_MAX_PX[scrollWidth];
  const effectiveStageWidth = stageWidth > 0 ? stageWidth : maxPx;
  if (scrollCustomWidthPct !== null) {
    return Math.max(
      200,
      Math.round(effectiveStageWidth * (scrollCustomWidthPct / 100)),
    );
  }
  if (fitMode === "width" || scrollWidth === "full") {
    return Math.max(200, Math.round(effectiveStageWidth));
  }
  return Math.max(200, Math.round(Math.min(effectiveStageWidth, maxPx)));
}

export function estimatePageHeight(
  meta: ChapterPageMeta | undefined,
  columnWidth: number,
  fitMode: FitMode,
  viewportHeight: number,
): number {
  const w = meta?.width;
  const h = meta?.height;
  if (typeof w === "number" && typeof h === "number" && w > 0 && h > 0) {
    if (fitMode === "original") {
      return Math.max(120, Math.round(h));
    }
    if (fitMode === "height") {
      const maxH = Math.max(
        300,
        (viewportHeight > 0 ? viewportHeight : 800) - 120,
      );
      return Math.max(120, Math.round(Math.min(h, maxH)));
    }
    const effectiveWidth = columnWidth > 0 ? columnWidth : 900;
    return Math.max(120, Math.round((h / w) * effectiveWidth));
  }
  return DEFAULT_ESTIMATED_PAGE_HEIGHT;
}

export function buildScrollOffsets(
  pageCount: number,
  estimatedHeights: readonly number[],
  measuredHeights: ReadonlyMap<number, number>,
  gap: number,
): number[] {
  const offsets = new Array<number>(pageCount + 1);
  offsets[0] = 0;
  for (let i = 0; i < pageCount; i += 1) {
    const height =
      measuredHeights.get(i) ??
      estimatedHeights[i] ??
      DEFAULT_ESTIMATED_PAGE_HEIGHT;
    const interGap = i < pageCount - 1 ? gap : 0;
    offsets[i + 1] = offsets[i] + height + interGap;
  }
  return offsets;
}

export function findPageIndexAtOffset(
  offsets: readonly number[],
  targetY: number,
): number {
  const count = offsets.length - 1;
  if (count <= 0) {
    return 0;
  }
  if (targetY <= 0) {
    return 0;
  }
  if (targetY >= offsets[count]) {
    return count - 1;
  }
  let lo = 0;
  let hi = count - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (offsets[mid] <= targetY) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  return lo;
}

export interface VirtualWindow {
  startIndex: number;
  endIndex: number;
  topSpacerHeight: number;
  bottomSpacerHeight: number;
  totalHeight: number;
}

export function computeVirtualWindow(
  offsets: readonly number[],
  scrollTop: number,
  viewportHeight: number,
  gap: number,
  fallbackAnchorIndex = 0,
): VirtualWindow {
  const count = offsets.length - 1;
  if (count <= 0) {
    return {
      startIndex: 0,
      endIndex: -1,
      topSpacerHeight: 0,
      bottomSpacerHeight: 0,
      totalHeight: 0,
    };
  }
  const totalHeight = offsets[count];
  let startIndex: number;
  let endIndex: number;

  if (viewportHeight > 0) {
    const minY = Math.max(0, scrollTop - 1.5 * viewportHeight);
    const maxY = Math.min(totalHeight, scrollTop + 2.0 * viewportHeight);
    startIndex = findPageIndexAtOffset(offsets, minY);
    endIndex = findPageIndexAtOffset(offsets, Math.max(minY, maxY - 1));
    startIndex = Math.max(0, Math.min(startIndex, count - 1));
    endIndex = Math.max(startIndex, Math.min(endIndex, count - 1));
  } else {
    const anchor =
      scrollTop > 0
        ? findPageIndexAtOffset(offsets, scrollTop)
        : Math.max(0, Math.min(fallbackAnchorIndex, count - 1));
    startIndex = Math.max(0, anchor - 2);
    endIndex = Math.min(count - 1, anchor + 3);
  }

  const topSpacerHeight =
    startIndex > 0 ? Math.max(0, offsets[startIndex] - gap) : 0;
  // In spaced mode (CSS Grid gap > 0), `.reader-scroll.spaced` inserts a CSS `gap`
  // between `page[endIndex]` and the bottom spacer (and between the bottom spacer
  // and `.reader-scroll-end`). `offsets[endIndex + 1]` already includes the gap
  // after `page[endIndex]`, so subtracting `gap` when `endIndex < count - 1`
  // prevents double-counting the extra gap introduced by mounting the spacer node.
  const remainingHeight =
    endIndex < count - 1 ? Math.max(0, totalHeight - offsets[endIndex + 1]) : 0;
  const bottomSpacerHeight =
    endIndex < count - 1 ? Math.max(0, remainingHeight - gap) : 0;

  return {
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    totalHeight,
  };
}

export function isLandscapePageMeta(meta: ChapterPageMeta | undefined): boolean {
  const w = meta?.width;
  const h = meta?.height;
  return typeof w === "number" && typeof h === "number" && w > 0 && h > 0 && w > h;
}

export function computeInitialLandscapePages(
  metas: readonly ChapterPageMeta[],
): Set<number> {
  const set = new Set<number>();
  for (let i = 0; i < metas.length; i += 1) {
    if (isLandscapePageMeta(metas[i])) {
      set.add(i);
    }
  }
  return set;
}

export interface ResolvedComicReaderPrefs {
  direction: ReadingDirection;
  fitMode: FitMode;
  readMode: ReadMode;
  spreadOffset: boolean;
  imageFilter: ImageFilterPreset;
  scrollWidth: ScrollWidth;
  scrollCustomWidthPct: number | null;
}

function isValidImageFilter(
  value: unknown,
): value is ImageFilterPreset {
  return value === "none" || value === "warm" || value === "contrast";
}

export function resolveInitialComicReaderPrefs(
  comic: LibraryComic | undefined,
  defaults: ReaderDefaults,
  fallbackFilter: ImageFilterPreset,
  fallbackScrollWidth: ScrollWidth,
): ResolvedComicReaderPrefs {
  const hasSavedPrefs = Boolean(comic?.prefsCustomized || comic?.lastReadAt);
  if (comic && hasSavedPrefs) {
    const parsedWidth = parseScrollWidthPref(
      comic.scrollWidth,
      fallbackScrollWidth,
    );
    return {
      direction: comic.readingDirection ?? defaults.readingDirection,
      fitMode: comic.fitMode ?? defaults.fitMode,
      readMode: comic.readMode ?? defaults.readMode,
      spreadOffset: Boolean(comic.spreadOffset),
      imageFilter: isValidImageFilter(comic.imageFilter)
        ? comic.imageFilter
        : fallbackFilter,
      scrollWidth: parsedWidth.preset,
      scrollCustomWidthPct: parsedWidth.customPct,
    };
  }

  let smartReadMode: ReadMode = defaults.readMode;
  let smartDirection: ReadingDirection = defaults.readingDirection;
  if (comic) {
    const hintText = [comic.name, ...(comic.tags ?? [])].join(" ");
    if (WEBTOON_HINT_RE.test(hintText)) {
      smartReadMode = "scroll";
    } else if (JAPANESE_RTL_HINT_RE.test(hintText)) {
      smartDirection = "rtl";
    }
  }

  return {
    direction: smartDirection,
    fitMode: defaults.fitMode,
    readMode: smartReadMode,
    spreadOffset: false,
    imageFilter: fallbackFilter,
    scrollWidth: fallbackScrollWidth,
    scrollCustomWidthPct: null,
  };
}
