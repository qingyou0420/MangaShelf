import type { LibraryComic, LibraryDelta } from "./types";

function stringArrayEqual(
  a: readonly string[] | undefined,
  b: readonly string[] | undefined,
): boolean {
  if (a === b) {
    return true;
  }
  const lenA = a?.length ?? 0;
  const lenB = b?.length ?? 0;
  if (lenA !== lenB) {
    return false;
  }
  if (!a || !b) {
    return lenA === 0 && lenB === 0;
  }
  for (let i = 0; i < lenA; i += 1) {
    if (a[i] !== b[i]) {
      return false;
    }
  }
  return true;
}

/**
 * Compares two `LibraryComic` snapshots so unchanged records can reuse the
 * previous object reference across sync/batch responses, keeping `searchQuery.ts`'s
 * `WeakMap<LibraryComic, PreparedSearchDoc>` index intact.
 */
export function isSameComicSnapshot(
  prev: LibraryComic,
  next: LibraryComic,
): boolean {
  if (prev === next) {
    return true;
  }
  return (
    prev.id === next.id &&
    prev.name === next.name &&
    prev.location === next.location &&
    (prev.sourceUri ?? null) === (next.sourceUri ?? null) &&
    (prev.seriesStatus ?? null) === (next.seriesStatus ?? null) &&
    (prev.author ?? null) === (next.author ?? null) &&
    prev.localPath === next.localPath &&
    (prev.coverPath ?? null) === (next.coverPath ?? null) &&
    prev.chapterCount === next.chapterCount &&
    prev.imageCount === next.imageCount &&
    (prev.latestChapterTitle ?? null) === (next.latestChapterTitle ?? null) &&
    prev.readProgressPage === next.readProgressPage &&
    (prev.lastReadChapterId ?? null) === (next.lastReadChapterId ?? null) &&
    (prev.lastReadChapterTitle ?? null) === (next.lastReadChapterTitle ?? null) &&
    (prev.lastReadAt ?? null) === (next.lastReadAt ?? null) &&
    (prev.lastReadChapterOrdinal ?? null) === (next.lastReadChapterOrdinal ?? null) &&
    (prev.lastReadChapterPages ?? 0) === (next.lastReadChapterPages ?? 0) &&
    prev.scanStatus === next.scanStatus &&
    prev.favorited === next.favorited &&
    prev.readingDirection === next.readingDirection &&
    prev.fitMode === next.fitMode &&
    prev.readMode === next.readMode &&
    Boolean(prev.spreadOffset) === Boolean(next.spreadOffset) &&
    (prev.imageFilter ?? null) === (next.imageFilter ?? null) &&
    (prev.scrollWidth ?? null) === (next.scrollWidth ?? null) &&
    Boolean(prev.prefsCustomized) === Boolean(next.prefsCustomized) &&
    (prev.shelfUpdatedAt ?? null) === (next.shelfUpdatedAt ?? null) &&
    (prev.shelfUpdateNote ?? null) === (next.shelfUpdateNote ?? null) &&
    (prev.updatedAt ?? null) === (next.updatedAt ?? null) &&
    (prev.bookmarkCount ?? 0) === (next.bookmarkCount ?? 0) &&
    stringArrayEqual(prev.tags, next.tags) &&
    stringArrayEqual(prev.collectionIds, next.collectionIds)
  );
}

/**
 * Merges a full incoming `LibraryComic[]` list against `current`, reusing the
 * exact previous object reference for every comic whose fields are unchanged.
 */
export function mergeComicsPreservingRefs(
  current: LibraryComic[],
  incoming: LibraryComic[],
): LibraryComic[] {
  if (current.length === 0) {
    return incoming;
  }
  const prevById = new Map<string, LibraryComic>();
  for (let i = 0; i < current.length; i += 1) {
    prevById.set(current[i].id, current[i]);
  }
  let allSame = current.length === incoming.length;
  const merged = new Array<LibraryComic>(incoming.length);
  for (let i = 0; i < incoming.length; i += 1) {
    const next = incoming[i];
    const prev = prevById.get(next.id);
    const chosen = prev && isSameComicSnapshot(prev, next) ? prev : next;
    merged[i] = chosen;
    if (allSame && chosen !== current[i]) {
      allSame = false;
    }
  }
  return allSame ? current : merged;
}

/**
 * Applies a targeted `LibraryDelta` (`upserted` + `deletedIds`) onto `current`,
 * preserving unchanged object references and avoiding unnecessary array clones.
 */
export function applyLibraryDelta(
  current: LibraryComic[],
  delta: LibraryDelta,
): LibraryComic[] {
  const deletedSet = new Set(delta.deletedIds ?? []);
  const upsertedList = delta.upserted ?? [];
  if (deletedSet.size === 0 && upsertedList.length === 0) {
    return current;
  }

  const upsertById = new Map<string, LibraryComic>();
  for (let i = 0; i < upsertedList.length; i += 1) {
    upsertById.set(upsertedList[i].id, upsertedList[i]);
  }

  const seenUpserts = new Set<string>();
  const nextList: LibraryComic[] = [];
  let changed = false;

  for (let i = 0; i < current.length; i += 1) {
    const prev = current[i];
    if (deletedSet.has(prev.id)) {
      changed = true;
      continue;
    }
    const incoming = upsertById.get(prev.id);
    if (incoming) {
      seenUpserts.add(prev.id);
      if (isSameComicSnapshot(prev, incoming)) {
        nextList.push(prev);
      } else {
        nextList.push(incoming);
        changed = true;
      }
    } else {
      nextList.push(prev);
    }
  }

  const additions: LibraryComic[] = [];
  for (let i = 0; i < upsertedList.length; i += 1) {
    const item = upsertedList[i];
    if (!seenUpserts.has(item.id) && !deletedSet.has(item.id)) {
      additions.push(item);
      changed = true;
    }
  }

  if (!changed) {
    return current;
  }
  return additions.length > 0 ? [...additions, ...nextList] : nextList;
}
