import { coverProgress } from "./progress";
import { resolveSourceAliasesForComic } from "./sources";
import type { LibraryComic } from "./types";

export interface QueryToken {
  prefix?: string;
  value: string;
}

export type CompiledSearchToken =
  | { kind: "author"; needle: string }
  | { kind: "tag"; needle: string }
  | { kind: "source"; needle: string }
  | { kind: "is"; flag: string }
  | { kind: "text"; needle: string };

export interface PreparedSearchDoc {
  authorLower: string;
  tagsLower: string[];
  haystackLower: string;
  sourceAliases: readonly string[] | null;
  unread: boolean;
  reading: boolean;
  finished: boolean;
  completed: boolean;
  ongoing: boolean;
  favorited: boolean;
  updated: boolean;
  bookmarked: boolean;
  missing: boolean;
}

const searchDocCache = new WeakMap<LibraryComic, PreparedSearchDoc>();

export function getPreparedSearchDoc(comic: LibraryComic): PreparedSearchDoc {
  const cached = searchDocCache.get(comic);
  if (cached) {
    return cached;
  }

  const authorLower = (comic.author ?? "").toLowerCase();
  const rawTags = comic.tags ?? [];
  const tagsLower = rawTags.map((tag) => tag.toLowerCase());
  const haystackLower = [
    comic.name.toLowerCase(),
    comic.location.toLowerCase(),
    authorLower,
    ...tagsLower,
  ].join(" ");
  const hasLastRead = Boolean(comic.lastReadAt);
  const progress = hasLastRead ? coverProgress(comic) : 0;

  const doc: PreparedSearchDoc = {
    authorLower,
    tagsLower,
    haystackLower,
    sourceAliases: resolveSourceAliasesForComic(comic),
    unread: !hasLastRead && (comic.readProgressPage ?? 0) === 0,
    reading: hasLastRead && progress < 0.99,
    finished: hasLastRead && progress >= 0.99,
    completed: comic.seriesStatus === "completed",
    ongoing: comic.seriesStatus === "ongoing",
    favorited: Boolean(comic.favorited),
    updated: Boolean(comic.shelfUpdateNote?.trim()),
    bookmarked: (comic.bookmarkCount ?? 0) > 0,
    missing: !comic.localPath,
  };

  searchDocCache.set(comic, doc);
  return doc;
}

export function tokenizeSearchQuery(rawQuery: string): QueryToken[] {
  const tokens: QueryToken[] = [];
  const trimmed = rawQuery.trim();
  if (!trimmed) {
    return tokens;
  }

  const pattern = /(?:([a-zA-Z\u4e00-\u9fa5]+):)?(?:"([^"]+)"|'([^']+)'|(\S+))/g;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(trimmed)) !== null) {
    const prefix = match[1]?.toLowerCase();
    const rawValue = match[2] ?? match[3] ?? match[4] ?? "";
    const value = rawValue.trim();
    if (!value) {
      continue;
    }
    tokens.push({ prefix, value });
  }
  return tokens;
}

export function compileSearchQuery(rawQuery: string): CompiledSearchToken[] {
  const tokens = tokenizeSearchQuery(rawQuery);
  if (tokens.length === 0) {
    return [];
  }
  const compiled: CompiledSearchToken[] = [];
  for (const token of tokens) {
    const lowerVal = token.value.toLowerCase();
    switch (token.prefix) {
      case "author":
      case "作者":
        compiled.push({ kind: "author", needle: lowerVal });
        break;
      case "tag":
      case "标签":
        compiled.push({ kind: "tag", needle: lowerVal });
        break;
      case "source":
      case "src":
      case "源":
        compiled.push({ kind: "source", needle: lowerVal });
        break;
      case "is":
        compiled.push({ kind: "is", flag: lowerVal });
        break;
      default:
        compiled.push({
          kind: "text",
          needle: token.prefix ? `${token.prefix}:${lowerVal}` : lowerVal,
        });
        break;
    }
  }
  return compiled;
}

export function matchesCompiledLibraryQuery(
  comic: LibraryComic,
  compiledTokens: readonly CompiledSearchToken[],
): boolean {
  if (compiledTokens.length === 0) {
    return true;
  }

  const doc = getPreparedSearchDoc(comic);

  for (let i = 0; i < compiledTokens.length; i += 1) {
    const token = compiledTokens[i];
    switch (token.kind) {
      case "author":
        if (!doc.authorLower.includes(token.needle)) {
          return false;
        }
        break;
      case "tag": {
        let matched = false;
        for (let j = 0; j < doc.tagsLower.length; j += 1) {
          if (doc.tagsLower[j].includes(token.needle)) {
            matched = true;
            break;
          }
        }
        if (!matched) {
          return false;
        }
        break;
      }
      case "source":
        if (!matchesPreparedSource(doc.sourceAliases, token.needle)) {
          return false;
        }
        break;
      case "is":
        if (!matchesPreparedIsFlag(doc, token.flag)) {
          return false;
        }
        break;
      case "text":
        if (!doc.haystackLower.includes(token.needle)) {
          return false;
        }
        break;
    }
  }

  return true;
}

export function matchesStructuredLibraryQuery(
  comic: LibraryComic,
  rawQuery: string,
): boolean {
  const compiled = compileSearchQuery(rawQuery);
  return matchesCompiledLibraryQuery(comic, compiled);
}

function matchesPreparedSource(
  aliases: readonly string[] | null,
  needle: string,
): boolean {
  if (!needle) {
    return true;
  }
  if (needle === "local" || needle === "本地") {
    return aliases === null;
  }
  if (needle === "remote" || needle === "online" || needle === "连载") {
    return aliases !== null;
  }
  if (!aliases || aliases.length === 0) {
    return false;
  }
  for (let i = 0; i < aliases.length; i += 1) {
    if (aliases[i] === needle || aliases[i].includes(needle)) {
      return true;
    }
  }
  return false;
}

function matchesPreparedIsFlag(doc: PreparedSearchDoc, flag: string): boolean {
  switch (flag) {
    case "unread":
    case "未读":
      return doc.unread;
    case "reading":
    case "在读":
      return doc.reading;
    case "read":
    case "finished":
    case "已读":
      return doc.finished;
    case "completed":
    case "完结":
      return doc.completed;
    case "ongoing":
    case "连载":
      return doc.ongoing;
    case "favorited":
    case "favorite":
    case "fav":
    case "收藏":
      return doc.favorited;
    case "updated":
    case "更新":
      return doc.updated;
    case "bookmarked":
    case "bookmark":
    case "书签":
      return doc.bookmarked;
    case "missing":
    case "失效":
      return doc.missing;
    default:
      return false;
  }
}
