import { formatSourceLabel } from "./sources";
import type { ChapterKind, LibraryComic, LocalChapter } from "./types";

const chapterTitleCollator = new Intl.Collator("zh-CN", { numeric: true });

export const SERIES_CHAPTER_SORT_DESC_KEY =
  "manga-library.series-chapter-sort-desc.v1";

export function loadSeriesChapterSortDesc(): boolean {
  try {
    const raw = window.localStorage.getItem(SERIES_CHAPTER_SORT_DESC_KEY);
    if (raw === "0") {
      return false;
    }
    return true;
  } catch {
    return true;
  }
}

export function saveSeriesChapterSortDesc(desc: boolean): void {
  try {
    window.localStorage.setItem(SERIES_CHAPTER_SORT_DESC_KEY, desc ? "1" : "0");
  } catch {
    // Ignore storage errors
  }
}

function chapterKindRank(kind: ChapterKind): number {
  switch (kind) {
    case "regular":
      return 0;
    case "machine_translation":
      return 1;
    case "volume":
      return 2;
    case "other":
    default:
      return 3;
  }
}

export function sortSeriesChapters(
  chapters: LocalChapter[],
  sortDesc: boolean,
): LocalChapter[] {
  return [...chapters].sort((a, b) => {
    const kindDiff =
      chapterKindRank(a.specialKind) - chapterKindRank(b.specialKind);
    if (kindDiff !== 0) {
      return kindDiff;
    }

    const aHasOrd =
      typeof a.ordinal === "number" && !Number.isNaN(a.ordinal);
    const bHasOrd =
      typeof b.ordinal === "number" && !Number.isNaN(b.ordinal);
    if (aHasOrd && bHasOrd && a.ordinal !== b.ordinal) {
      return sortDesc
        ? (b.ordinal as number) - (a.ordinal as number)
        : (a.ordinal as number) - (b.ordinal as number);
    }
    if (aHasOrd !== bHasOrd) {
      return aHasOrd ? -1 : 1;
    }

    const titleCmp = chapterTitleCollator.compare(a.title, b.title);
    return sortDesc ? -titleCmp : titleCmp;
  });
}

export function resolveUpdatedChapterIds(
  chapters: LocalChapter[],
  comic?: LibraryComic,
): Set<string> {
  const explicit = new Set<string>();
  for (const chapter of chapters) {
    if (chapter.isUpdated) {
      explicit.add(chapter.id);
    }
  }
  if (explicit.size > 0) {
    return explicit;
  }
  const note = comic?.shelfUpdateNote?.trim();
  if (!note) {
    return explicit;
  }
  const match = note.match(/^(?:新增|更新了)\s*(\d+)\s*话$/);
  if (!match) {
    return explicit;
  }
  const targetCount = Number.parseInt(match[1], 10);
  if (!Number.isFinite(targetCount) || targetCount <= 0) {
    return explicit;
  }
  const sortedDesc = sortSeriesChapters(chapters, true);
  for (const chapter of sortedDesc) {
    if (explicit.size >= targetCount) {
      break;
    }
    if (
      chapter.specialKind === "regular" &&
      chapter.readProgressPage === 0 &&
      comic?.lastReadChapterId !== chapter.id
    ) {
      explicit.add(chapter.id);
    }
  }
  if (explicit.size === 0) {
    for (const chapter of sortedDesc.slice(0, targetCount)) {
      explicit.add(chapter.id);
    }
  }
  return explicit;
}

export function inferSourcePlatformLabel(
  uriOrId?: string | null,
): string | undefined {
  return formatSourceLabel(uriOrId, "full");
}
