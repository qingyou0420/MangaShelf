import type { LocalChapter, ReadMode } from "../../lib/types";

export interface SpreadLayoutOptions {
  totalPages: number;
  spreadCover: boolean;
  spreadOffset: boolean;
  landscapePages: ReadonlySet<number>;
}

/**
 * Returns whether page 0 (the cover) should be rendered solo in spread mode
 * after applying the odd/even spread offset toggle.
 */
export function isEffectiveCoverSolo(
  spreadCover: boolean,
  spreadOffset: boolean,
): boolean {
  return spreadOffset ? !spreadCover : spreadCover;
}

/**
 * Determines whether the page at `index` should occupy a single-page slot
 * instead of pairing with `index + 1` in double-page spread mode.
 */
export function isSoloSpreadPage(
  index: number,
  options: SpreadLayoutOptions,
): boolean {
  const { totalPages, spreadCover, spreadOffset, landscapePages } = options;
  if (index < 0 || index >= totalPages) {
    return true;
  }
  if (index === 0 && isEffectiveCoverSolo(spreadCover, spreadOffset)) {
    return true;
  }
  if (landscapePages.has(index) || landscapePages.has(index + 1)) {
    return true;
  }
  return index + 1 >= totalPages;
}

/**
 * Computes the ordered list of valid starting page indices for every spread
 * across a chapter of `totalPages` pages.
 */
export function computeSpreadStarts(options: SpreadLayoutOptions): number[] {
  const starts: number[] = [];
  let idx = 0;
  while (idx < options.totalPages) {
    starts.push(idx);
    idx += isSoloSpreadPage(idx, options) ? 1 : 2;
  }
  return starts;
}

/**
 * Computes the next page/spread start index when turning forward (`delta > 0`)
 * or backward (`delta < 0`). Returns `< 0` when stepping before page 0 and
 * `>= totalPages` when stepping past the end of the chapter.
 */
export function computeNextSpreadIndex(
  index: number,
  delta: number,
  readMode: ReadMode,
  options: SpreadLayoutOptions,
): number {
  if (readMode !== "spread") {
    return index + delta;
  }
  if (delta > 0) {
    return isSoloSpreadPage(index, options) ? index + 1 : index + 2;
  }
  if (index <= 0) {
    return -1;
  }
  const starts = computeSpreadStarts(options);
  for (let i = starts.length - 1; i >= 0; i -= 1) {
    if (starts[i] < index) {
      return starts[i];
    }
  }
  return 0;
}

/**
 * Computes the starting index of the last page or last spread in a chapter
 * (used when navigating backward from the next chapter).
 */
export function computeLastSpreadStart(
  readMode: ReadMode,
  options: SpreadLayoutOptions,
): number {
  const { totalPages } = options;
  if (totalPages <= 1) {
    return 0;
  }
  if (readMode !== "spread") {
    return totalPages - 1;
  }
  const starts = computeSpreadStarts(options);
  return starts[starts.length - 1] ?? 0;
}

/**
 * Aligns an arbitrary page index to the start of the spread that contains it.
 */
export function alignSpreadIndex(
  index: number,
  readMode: ReadMode,
  options: SpreadLayoutOptions,
): number {
  if (readMode !== "spread") {
    return index;
  }
  const effectiveOptions: SpreadLayoutOptions = {
    ...options,
    totalPages: Math.max(options.totalPages, index + 1),
  };
  const starts = computeSpreadStarts(effectiveOptions);
  for (let i = starts.length - 1; i >= 0; i -= 1) {
    if (starts[i] <= index) {
      return starts[i];
    }
  }
  return 0;
}

/**
 * Formats the reader page counter label (e.g. `1 / 20` or `2-3 / 20`).
 */
export function formatReaderPageLabel(
  pageIndex: number,
  totalPages: number,
  readMode: ReadMode,
  showSpreadPair: boolean,
): string {
  if (totalPages <= 0) {
    return "0 / 0";
  }
  if (
    readMode === "spread" &&
    totalPages > 1 &&
    showSpreadPair &&
    pageIndex + 1 < totalPages
  ) {
    const spreadSecondIndex = Math.min(pageIndex + 1, totalPages - 1);
    return `${pageIndex + 1}-${spreadSecondIndex + 1} / ${totalPages}`;
  }
  return `${pageIndex + 1} / ${totalPages}`;
}

/**
 * Resolves the previous (`delta = -1`) or next (`delta = 1`) chapter in reading
 * order, preferring chapters of the same `specialKind` before falling back to
 * the full chapter sequence.
 */
export function getAdjacentChapter(
  list: LocalChapter[],
  current: LocalChapter | undefined,
  delta: number,
): LocalChapter | undefined {
  if (!current) {
    return undefined;
  }
  const sameKind = list.filter((ch) => ch.specialKind === current.specialKind);
  const sameIndex = sameKind.findIndex((ch) => ch.id === current.id);
  if (sameIndex >= 0 && sameKind[sameIndex + delta]) {
    return sameKind[sameIndex + delta];
  }
  const fullIndex = list.findIndex((ch) => ch.id === current.id);
  if (fullIndex < 0) {
    return undefined;
  }
  return list[fullIndex + delta];
}
