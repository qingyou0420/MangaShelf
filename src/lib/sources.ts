import type { LibraryComic } from "./types";

export const REMOTE_URI_RE = /^(cp|mhg|dm5|bz|1234|bato|nt|park|gf):.+$/i;

export type SourceLabelStyle = "full" | "compact";

interface SourceMeta {
  prefix: string;
  fullLabel: string;
  compactLabel: string;
  aliases: string[];
  active: boolean;
}

const SOURCE_REGISTRY: SourceMeta[] = [
  {
    prefix: "cp",
    fullLabel: "拷贝漫画",
    compactLabel: "拷贝",
    aliases: ["cp", "copy", "copymanga", "拷贝", "拷贝漫画"],
    active: true,
  },
  {
    prefix: "mhg",
    fullLabel: "漫画柜",
    compactLabel: "漫画柜",
    aliases: ["mhg", "manhuagui", "漫画柜"],
    active: true,
  },
  {
    prefix: "dm5",
    fullLabel: "动漫屋",
    compactLabel: "动漫屋",
    aliases: ["dm5", "动漫屋"],
    active: true,
  },
  {
    prefix: "bz",
    fullLabel: "包子漫画",
    compactLabel: "Mangabz",
    aliases: ["bz", "mangabz", "baozimh", "包子", "包子漫画"],
    active: true,
  },
  // Legacy read-only badge mappings retained for previously imported comics
  {
    prefix: "1234",
    fullLabel: "漫画1234",
    compactLabel: "漫画1234",
    aliases: ["1234", "mh1234", "漫画1234"],
    active: false,
  },
  {
    prefix: "bato",
    fullLabel: "BATO",
    compactLabel: "BATO",
    aliases: ["bato", "batoto"],
    active: false,
  },
  {
    prefix: "nt",
    fullLabel: "Manganato",
    compactLabel: "Manganato",
    aliases: ["nt", "manganato", "nelomanga"],
    active: false,
  },
  {
    prefix: "park",
    fullLabel: "MangaPark",
    compactLabel: "MangaPark",
    aliases: ["park", "mangapark"],
    active: false,
  },
  {
    prefix: "gf",
    fullLabel: "古风漫画",
    compactLabel: "古风",
    aliases: ["gf", "gufeng", "古风", "古风漫画"],
    active: false,
  },
];

export const ACTIVE_SOURCE_LIST = SOURCE_REGISTRY.filter((item) => item.active);

export const SUPPORTED_SOURCES_SUMMARY =
  "拷贝漫画 (copy4000 / 2025copy) · 漫画柜 (manhuagui) · 动漫屋 (dm5) · 包子漫画 (baozimh / Mangabz)";

export function isActiveSourcePrefix(prefix?: string | null): boolean {
  const lower = (prefix ?? "").trim().toLowerCase();
  return ACTIVE_SOURCE_LIST.some((item) => item.prefix === lower);
}

export function extractSourcePrefix(uriOrId?: string | null): string | undefined {
  const lower = (uriOrId ?? "").trim().toLowerCase();
  const colonIdx = lower.indexOf(":");
  if (colonIdx <= 0) {
    return undefined;
  }
  const prefix = lower.slice(0, colonIdx);
  return SOURCE_REGISTRY.some((item) => item.prefix === prefix) ? prefix : undefined;
}

export function formatSourceLabel(
  uriOrId?: string | null,
  style: SourceLabelStyle = "full",
): string | undefined {
  const prefix = extractSourcePrefix(uriOrId);
  if (!prefix) {
    return undefined;
  }
  const entry = SOURCE_REGISTRY.find((item) => item.prefix === prefix);
  if (!entry) {
    return undefined;
  }
  return style === "compact" ? entry.compactLabel : entry.fullLabel;
}

export function remoteUriForComic(comic: LibraryComic): string | undefined {
  const fromField = comic.sourceUri?.trim();
  if (fromField && REMOTE_URI_RE.test(fromField)) {
    return fromField;
  }
  const fromId = comic.id?.trim();
  if (fromId && REMOTE_URI_RE.test(fromId)) {
    return fromId;
  }
  return undefined;
}

export function resolveSourceAliasesForComic(
  comic: LibraryComic,
): readonly string[] | null {
  const remoteUri = remoteUriForComic(comic);
  if (!remoteUri) {
    return null;
  }
  const prefix = extractSourcePrefix(remoteUri);
  if (!prefix) {
    return [];
  }
  const entry = SOURCE_REGISTRY.find((item) => item.prefix === prefix);
  return entry ? entry.aliases : [];
}

export function matchesSourceQuery(comic: LibraryComic, queryToken: string): boolean {
  const normalized = queryToken.trim().toLowerCase();
  if (!normalized) {
    return true;
  }
  const aliases = resolveSourceAliasesForComic(comic);
  if (normalized === "local" || normalized === "本地") {
    return aliases === null;
  }
  if (normalized === "remote" || normalized === "online" || normalized === "连载") {
    return aliases !== null;
  }
  if (!aliases || aliases.length === 0) {
    return false;
  }
  return aliases.some(
    (alias) => alias === normalized || alias.includes(normalized),
  );
}
