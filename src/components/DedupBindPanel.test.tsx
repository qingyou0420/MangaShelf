import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DedupBindPanel } from "./DedupBindPanel";
import {
  applyMangaBatchBind,
  executeMangaDeduplicate,
  getMangaBatchBindState,
  openPath,
  scanMangaDuplicates,
  startMangaBatchBindScan,
  stopMangaBatchBindScan,
} from "../lib/api";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string) => `asset://${path}`,
  invoke: vi.fn(),
}));

vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  scanMangaDuplicates: vi.fn(),
  executeMangaDeduplicate: vi.fn(),
  getMangaBatchBindState: vi.fn(),
  startMangaBatchBindScan: vi.fn(),
  stopMangaBatchBindScan: vi.fn(),
  applyMangaBatchBind: vi.fn(),
  openPath: vi.fn(),
}));

const scanMangaDuplicatesMock = vi.mocked(scanMangaDuplicates);
const executeMangaDeduplicateMock = vi.mocked(executeMangaDeduplicate);
const getMangaBatchBindStateMock = vi.mocked(getMangaBatchBindState);
const startMangaBatchBindScanMock = vi.mocked(startMangaBatchBindScan);
const stopMangaBatchBindScanMock = vi.mocked(stopMangaBatchBindScan);
const applyMangaBatchBindMock = vi.mocked(applyMangaBatchBind);
const openPathMock = vi.mocked(openPath);

describe("DedupBindPanel", () => {
  beforeEach(() => {
    window.localStorage.clear();
    scanMangaDuplicatesMock.mockReset();
    executeMangaDeduplicateMock.mockReset();
    getMangaBatchBindStateMock.mockReset();
    startMangaBatchBindScanMock.mockReset();
    stopMangaBatchBindScanMock.mockReset();
    applyMangaBatchBindMock.mockReset();
    openPathMock.mockReset();

    scanMangaDuplicatesMock.mockResolvedValue({
      trashDirPath: "E:\\书架\\.manga-library\\dedup-trash",
      trashedFolderCount: 1,
      groups: [
        {
          groupId: "dup:rujiantongxuerumole",
          canonicalTitle: "入间同学入魔了",
          confidence: 1.0,
          matchReason: "繁简/异体字同名",
          recommendedWinnerId: "mhg:23394",
          recommendedRemoteUri: "mhg:23394",
          winnerReason:
            "正篇更新领先（第463话 vs 第458话） · 采样分辨率更高（1200×1750 vs 800×1200）",
          members: [
            {
              comicId: "mhg:23394",
              name: "入间同学入魔了",
              location: "入间同学入魔了",
              localPath: "E:\\书架\\入间同学入魔了",
              onDisk: true,
              trackedInMangacon: true,
              mangaConId: 2,
              sourceUri: "mhg:23394",
              sourceLabel: "漫画柜",
              authors: ["西修"],
              favorited: false,
              chapterCount: 515,
              regularChapterCount: 463,
              tankobonCount: 40,
              maxRegularOrdinal: 463,
              latestChapterTitle: "第463话",
              imageCount: 9200,
              sampledWidth: 1200,
              sampledHeight: 1750,
              avgPageKb: 380,
              imageFormat: "WEBP",
              qualityLabel: "1200×1750 · 380 KB/页 WEBP",
              score: 52000,
            },
            {
              comicId: "cp:rujiantongxuerumole",
              name: "入間同學入魔了",
              location: "入間同學入魔了",
              localPath: "E:\\书架\\入間同學入魔了",
              onDisk: true,
              trackedInMangacon: true,
              mangaConId: 1,
              sourceUri: "cp:rujiantongxuerumole",
              sourceLabel: "拷贝漫画",
              authors: ["西修"],
              favorited: true,
              chapterCount: 458,
              regularChapterCount: 458,
              tankobonCount: 0,
              maxRegularOrdinal: 458,
              latestChapterTitle: "第458话",
              imageCount: 8900,
              sampledWidth: 800,
              sampledHeight: 1200,
              avgPageKb: 220,
              imageFormat: "WEBP",
              qualityLabel: "800×1200 · 220 KB/页 WEBP",
              score: 50500,
            },
          ],
        },
      ],
    });

    getMangaBatchBindStateMock.mockResolvedValue({
      totalUnlinked: 2,
      matchedReadyCount: 1,
      duplicateOfTrackedCount: 1,
      unscannedCount: 0,
      noMatchCount: 0,
      progress: {
        running: false,
        scannedCount: 2,
        totalCount: 2,
        matchedCount: 1,
        currentComicName: "",
      },
      items: [
        {
          comicId: "local:clevatess",
          name: "Clevatess - 魔獸之王與嬰兒與屍之勇者",
          location: "Clevatess - 魔獸之王與嬰兒與屍之勇者",
          localChapterCount: 52,
          latestLocalChapter: "第52话",
          isLikelyDoujinOrOneshot: false,
          scanState: "matched",
          recommendedUri: "mhg:55604",
          selectionReason: "漫画柜正篇更新领先（第88话 vs 第56话）",
          confidence: 0.96,
          cpCandidate: {
            uri: "cp:clevatess",
            sourceKey: "cp",
            sourceLabel: "拷贝漫画",
            name: "Clevatess-魔兽之王与婴儿与尸之勇者",
            aliases: [],
            authors: ["岩原裕二"],
            finished: false,
            totalChapters: 56,
            regularChapterCount: 56,
            tankobonCount: 0,
            maxRegularOrdinal: 56,
            latestChapter: "第56话",
            similarity: 0.98,
            qualityTierNote: "1500px 高清无水印原图",
            score: 6200,
          },
          mhgCandidate: {
            uri: "mhg:55604",
            sourceKey: "mhg",
            sourceLabel: "漫画柜",
            name: "克雷瓦提斯-魔兽之王与婴儿与尸之勇者",
            aliases: [],
            authors: ["岩原裕二"],
            finished: false,
            totalChapters: 88,
            regularChapterCount: 88,
            tankobonCount: 0,
            maxRegularOrdinal: 88,
            latestChapter: "第88话",
            similarity: 0.96,
            qualityTierNote: "标准高清图源",
            score: 9400,
          },
        },
        {
          comicId: "local:dup",
          name: "電鋸人",
          location: "電鋸人",
          localChapterCount: 120,
          latestLocalChapter: "第120话",
          isLikelyDoujinOrOneshot: false,
          scanState: "duplicate_of_tracked",
          confidence: 1.0,
          duplicateTrackedName: "电锯人",
          duplicateTrackedUri: "cp:dianjuren",
          selectionReason:
            "远程匹配到已追更《电锯人》（拷贝漫画），建议前往「跨源同书去重」一键合并",
        },
      ],
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("renders cross-site duplicate group, recommends higher-chapter/quality winner, and executes safe deduplication", async () => {
    const user = userEvent.setup();
    const showToast = vi.fn();
    const confirm = vi.fn().mockResolvedValue(true);
    const onSyncLocations = vi.fn().mockResolvedValue(undefined);
    const onRefreshOverview = vi.fn();

    executeMangaDeduplicateMock.mockResolvedValue({
      backupPath: "C:\\MangaCon.dat.companion-backup-1",
      groupsProcessed: 1,
      removedMangaconEntries: 1,
      removedLibraryComics: 1,
      movedFoldersToTrash: 1,
      rescuedChapters: 2,
      reboundWinners: 0,
      trashDirPath: "E:\\书架\\.manga-library\\dedup-trash",
      affectedLocations: ["入间同学入魔了", "入間同學入魔了"],
    });

    render(
      <DedupBindPanel
        bookshelfRoot="E:\书架"
        databasePath="E:\书架\manga-library.sqlite"
        showToast={showToast}
        confirm={confirm}
        onSyncLocations={onSyncLocations}
        onRefreshOverview={onRefreshOverview}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByText(/正篇更新领先（第463话 vs 第458话）/),
      ).toBeTruthy();
    });

    await user.click(screen.getByRole("button", { name: /一键择优去重/ }));

    await waitFor(() => {
      expect(confirm).toHaveBeenCalledTimes(1);
      expect(executeMangaDeduplicateMock).toHaveBeenCalledWith({
        bookshelfRoot: "E:\\书架",
        databasePath: "E:\\书架\\manga-library.sqlite",
        request: {
          plans: [
            {
              groupId: "dup:rujiantongxuerumole",
              winnerComicId: "mhg:23394",
              loserComicIds: ["cp:rujiantongxuerumole"],
              preferredRemoteUri: "mhg:23394",
            },
          ],
          moveLoserFoldersToTrash: true,
          mergeMissingChapters: true,
        },
      });
    });
    expect(onSyncLocations).toHaveBeenCalledWith(
      ["入间同学入魔了", "入間同學入魔了"],
      true,
    );
    expect(onRefreshOverview).toHaveBeenCalledWith(false);
  });

  it("keeps post-commit trash failures visible after refreshing the reports", async () => {
    const user = userEvent.setup();
    const showToast = vi.fn();
    executeMangaDeduplicateMock.mockResolvedValue({
      groupsProcessed: 1,
      removedMangaconEntries: 1,
      removedLibraryComics: 1,
      movedFoldersToTrash: 0,
      rescuedChapters: 1,
      reboundWinners: 0,
      trashDirPath: "E:\\书架\\.manga-library\\dedup-trash",
      trashMoveErrors: ["未移入回收目录，原件保留在 E:\\书架\\副本"],
      affectedLocations: ["主本", "副本"],
    });
    render(
      <DedupBindPanel
        bookshelfRoot="E:\书架"
        databasePath="E:\书架\manga-library.sqlite"
        showToast={showToast}
        onSyncLocations={vi.fn().mockResolvedValue(undefined)}
        onRefreshOverview={vi.fn()}
      />,
    );
    await screen.findByText(/正篇更新领先/);
    await user.click(screen.getByRole("button", { name: /一键择优去重/ }));
    expect((await screen.findByRole("alert")).textContent).toContain("原件保留在 E:\\书架\\副本");
    await waitFor(() => expect(showToast).toHaveBeenCalledWith(expect.stringContaining("1 项回收异常")));
  });

  it("supports switching between CopyManga & Manhuagui candidates and applying batch tracking bind", async () => {
    const user = userEvent.setup();
    const showToast = vi.fn();
    const onSyncLocations = vi.fn().mockResolvedValue(undefined);
    const onRefreshOverview = vi.fn();

    applyMangaBatchBindMock.mockResolvedValue({
      backupPath: "C:\\MangaCon.dat.companion-backup-2",
      boundCount: 1,
      failedCount: 0,
      newRemoteChaptersMarked: 36,
      queuedTasks: 0,
      launchedDownloader: false,
      affectedLocations: ["Clevatess - 魔獸之王與嬰兒與屍之勇者"],
      errors: [],
    });

    render(
      <DedupBindPanel
        bookshelfRoot="E:\书架"
        databasePath="E:\书架\manga-library.sqlite"
        initialSubView="bind"
        showToast={showToast}
        onSyncLocations={onSyncLocations}
        onRefreshOverview={onRefreshOverview}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByText(/克雷瓦提斯-魔兽之王与婴儿与尸之勇者/),
      ).toBeTruthy();
    });

    // By default, mhg:55604 is auto-selected because it has 88 chapters vs 56
    await user.click(
      screen.getByRole("button", { name: /一键绑定已选追更源（1 部）/ }),
    );

    await waitFor(() => {
      expect(applyMangaBatchBindMock).toHaveBeenCalledWith({
        bookshelfRoot: "E:\\书架",
        databasePath: "E:\\书架\\manga-library.sqlite",
        request: {
          selections: [
            {
              comicId: "local:clevatess",
              location: "Clevatess - 魔獸之王與嬰兒與屍之勇者",
              targetUri: "mhg:55604",
            },
          ],
          queueNewRemoteChapters: false,
        },
      });
    });
    expect(onSyncLocations).toHaveBeenCalledWith(
      ["Clevatess - 魔獸之王與嬰兒與屍之勇者"],
      true,
    );
    expect(onRefreshOverview).toHaveBeenCalledWith(false);
  });

  it("falls back to on-disk local folder when recommendedWinnerId points to an off-disk ghost and supports ignoring groups", async () => {
    const user = userEvent.setup();
    const showToast = vi.fn();
    const confirm = vi.fn().mockResolvedValue(true);
    const onSyncLocations = vi.fn().mockResolvedValue(undefined);
    const onRefreshOverview = vi.fn();

    scanMangaDuplicatesMock.mockResolvedValue({
      trashDirPath: "E:\\书架\\.manga-library\\dedup-trash",
      trashedFolderCount: 69,
      groups: [
        {
          groupId: "dup:yishijieyouxiannongjia",
          canonicalTitle: "异世界悠闲农家",
          confidence: 1.0,
          matchReason: "繁简/异体字同名",
          recommendedWinnerId: "mc_only:cp:yishijieyouxiannongjia",
          recommendedRemoteUri: "cp:yishijieyouxiannongjia",
          winnerReason: "保留有本地章节文件的《异世界悠闲农家》",
          members: [
            {
              comicId: "mc_only:cp:yishijieyouxiannongjia",
              name: "異世界悠閑農家",
              location: "異世界悠閑農家",
              localPath: null,
              onDisk: false,
              trackedInMangacon: true,
              mangaConId: 10,
              sourceUri: "cp:yishijieyouxiannongjia",
              sourceLabel: "拷贝漫画",
              authors: [],
              favorited: false,
              chapterCount: 218,
              regularChapterCount: 218,
              tankobonCount: 0,
              maxRegularOrdinal: 218,
              latestChapterTitle: "第218话",
              imageCount: 0,
              sampledWidth: 0,
              sampledHeight: 0,
              avgPageKb: 0,
              imageFormat: null,
              qualityLabel: "无本地目录（仅追更记录）",
              score: 23916,
            },
            {
              comicId: "local:nongjia",
              name: "异世界悠闲农家",
              location: "异世界悠闲农家",
              localPath: "E:\\书架\\异世界悠闲农家",
              onDisk: true,
              trackedInMangacon: false,
              mangaConId: null,
              sourceUri: null,
              sourceLabel: "未绑定本地",
              authors: [],
              favorited: false,
              chapterCount: 14,
              regularChapterCount: 14,
              tankobonCount: 0,
              maxRegularOrdinal: 14,
              latestChapterTitle: "第14话",
              imageCount: 280,
              sampledWidth: 1000,
              sampledHeight: 1420,
              avgPageKb: 260,
              imageFormat: "WEBP",
              qualityLabel: "1000×1420 · 260 KB/页 WEBP",
              score: 1620,
            },
          ],
        },
      ],
    });

    executeMangaDeduplicateMock.mockResolvedValue({
      backupPath: "C:\\MangaCon.dat.companion-backup-3",
      groupsProcessed: 1,
      removedMangaconEntries: 0,
      removedLibraryComics: 1,
      movedFoldersToTrash: 0,
      rescuedChapters: 0,
      reboundWinners: 1,
      trashDirPath: "E:\\书架\\.manga-library\\dedup-trash",
      affectedLocations: ["异世界悠闲农家"],
    });

    render(
      <DedupBindPanel
        bookshelfRoot="E:\书架"
        databasePath="E:\书架\manga-library.sqlite"
        showToast={showToast}
        confirm={confirm}
        onSyncLocations={onSyncLocations}
        onRefreshOverview={onRefreshOverview}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText(/无本地目录（仅追更记录）/)).toBeTruthy();
    });

    // Test ignoring and restoring a group first
    await user.click(screen.getByRole("button", { name: /忽略此组（非同书）/ }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /恢复已忽略 \(1\)/ })).toBeTruthy();
    });
    await user.click(screen.getByRole("button", { name: /恢复已忽略 \(1\)/ }));

    // Execute deduplication: `local:nongjia` (`onDisk: true`) must be chosen as Winner!
    await user.click(screen.getByRole("button", { name: /一键择优去重/ }));
    await waitFor(() => {
      expect(confirm).toHaveBeenCalledTimes(1);
      expect(executeMangaDeduplicateMock).toHaveBeenCalledWith({
        bookshelfRoot: "E:\\书架",
        databasePath: "E:\\书架\\manga-library.sqlite",
        request: {
          plans: [
            {
              groupId: "dup:yishijieyouxiannongjia",
              winnerComicId: "local:nongjia",
              loserComicIds: ["mc_only:cp:yishijieyouxiannongjia"],
              preferredRemoteUri: "cp:yishijieyouxiannongjia",
            },
          ],
          moveLoserFoldersToTrash: true,
          mergeMissingChapters: true,
        },
      });
    });
  });

  it("displays site circuit-breaker warning, lightweight single-site candidate metadata, and dual-site upgrade CTA", async () => {
    getMangaBatchBindStateMock.mockResolvedValue({
      totalUnlinked: 2,
      matchedReadyCount: 1,
      duplicateOfTrackedCount: 0,
      unscannedCount: 0,
      noMatchCount: 1,
      partialCount: 1,
      progress: {
        running: false,
        scannedCount: 2,
        totalCount: 2,
        matchedCount: 1,
        currentComicName: "",
        siteWarning:
          "检测到漫画柜连接超时（当前代理节点握手失败），已自动熔断跳过超时等待，仅用拷贝漫画极速搜源",
      },
      items: [
        {
          comicId: "local:frieren",
          name: "葬送的芙莉莲",
          location: "葬送的芙莉莲",
          localChapterCount: 130,
          latestLocalChapter: "第130话",
          isLikelyDoujinOrOneshot: false,
          scanState: "matched",
          partialSites: true,
          recommendedUri: "cp:zangsongdefulilian",
          selectionReason:
            "单站命中拷贝漫画《葬送的芙莉莲》（1500px 无水印原图源）（另一站连接超时未参与比价）",
          confidence: 1.0,
          cpCandidate: {
            uri: "cp:zangsongdefulilian",
            sourceKey: "cp",
            sourceLabel: "拷贝漫画",
            name: "葬送的芙莉莲",
            aliases: [],
            authors: ["山田钟人"],
            finished: false,
            totalChapters: 0,
            regularChapterCount: 0,
            tankobonCount: 0,
            maxRegularOrdinal: null,
            latestChapter: null,
            similarity: 1.0,
            qualityTierNote: "1500px 原图级 · 无站方水印",
            score: 185,
          },
        },
        {
          comicId: "local:timeout",
          name: "某部漫画柜独占漫画",
          location: "某部漫画柜独占漫画",
          localChapterCount: 20,
          latestLocalChapter: "第20话",
          isLikelyDoujinOrOneshot: false,
          scanState: "error",
          partialSites: true,
          confidence: 0,
          errorMessage: "拷贝漫画未命中，漫画柜连接超时未完成检索",
          selectionReason: "拷贝漫画未命中，漫画柜连接超时未完成检索；恢复网络后可一键重扫",
        },
      ],
    });

    render(
      <DedupBindPanel
        bookshelfRoot="E:\书架"
        databasePath="E:\书架\manga-library.sqlite"
        initialSubView="bind"
        showToast={vi.fn()}
        onSyncLocations={vi.fn().mockResolvedValue(undefined)}
        onRefreshOverview={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByText(/检测到漫画柜连接超时（当前代理节点握手失败）/),
      ).toBeTruthy();
    });
    expect(
      screen.getByRole("button", { name: /补齐双站比对（1 部单站命中）/ }),
    ).toBeTruthy();
    expect(screen.getByText("单站命中 · 绑定时同步章节")).toBeTruthy();
    expect(screen.getByText("单站先命中")).toBeTruthy();
    expect(screen.getByText("站点超时待重试")).toBeTruthy();
  });

  it("removes silent 240-item truncation and paginates/expands all unlinked bind items on demand", async () => {
    const user = userEvent.setup();
    const manyItems = Array.from({ length: 280 }, (_, idx) => ({
      comicId: `local:unlinked-${idx + 1}`,
      name: `未绑定长列表漫画_${idx + 1}`,
      location: `未绑定长列表漫画_${idx + 1}`,
      localChapterCount: 10,
      latestLocalChapter: "第10话",
      isLikelyDoujinOrOneshot: false,
      scanState: "unscanned",
      confidence: 0,
    }));
    getMangaBatchBindStateMock.mockResolvedValue({
      totalUnlinked: 280,
      matchedReadyCount: 0,
      duplicateOfTrackedCount: 0,
      unscannedCount: 280,
      noMatchCount: 0,
      progress: {
        running: false,
        scannedCount: 0,
        totalCount: 280,
        matchedCount: 0,
        currentComicName: "",
      },
      items: manyItems,
    });

    render(
      <DedupBindPanel
        bookshelfRoot="E:\书架"
        databasePath="E:\书架\manga-library.sqlite"
        initialSubView="bind"
        showToast={vi.fn()}
        onSyncLocations={vi.fn().mockResolvedValue(undefined)}
        onRefreshOverview={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("bind-load-more-bar")).toHaveTextContent(
        "已显示 120 / 280 部未绑定漫画",
      );
    });
    expect(screen.queryByText("未绑定长列表漫画_280")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "加载更多 (+120)" }));
    expect(screen.getByTestId("bind-load-more-bar")).toHaveTextContent(
      "已显示 240 / 280 部未绑定漫画",
    );

    await user.click(screen.getByRole("button", { name: "展开全部 (280)" }));
    expect(screen.getByText("未绑定长列表漫画_280")).toBeInTheDocument();
    expect(screen.queryByTestId("bind-load-more-bar")).not.toBeInTheDocument();
  });
});
