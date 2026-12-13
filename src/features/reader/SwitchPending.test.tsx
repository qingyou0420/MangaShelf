import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ReaderView } from "./ReaderView";
import type { LibraryComic, LocalChapter } from "../../lib/types";

vi.mock("../../lib/api", () => ({
  listenExtractProgress: vi.fn().mockResolvedValue(() => undefined),
  scanLocalChapters: vi.fn(),
  listChapterPages: vi.fn(),
  listChapterPageMetas: vi.fn(),
  toAssetUrl: (path: string) => "asset://" + path,
  listBookmarks: vi.fn().mockResolvedValue([]),
  toggleBookmark: vi.fn().mockResolvedValue([]),
}));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const comic: LibraryComic = {
  id: "local:a", name: "A", location: "A", localPath: "A",
  tags: [], chapterCount: 2, imageCount: 4, readProgressPage: 2,
  lastReadChapterId: "local:a::第01话", scanStatus: "matched",
  favorited: false, readingDirection: "ltr", fitMode: "contain",
};

it("第 2 话尚未加载时，定时器和退出均不应保存该话的进度", async () => {
  const saveProgress = vi.fn().mockResolvedValue(undefined);
  const listPages = vi.fn((path: string) =>
    path === "A" ? Promise.resolve(["1.jpg", "2.jpg", "3.jpg"])
      : new Promise<string[]>(() => { /* 保持下一话加载中 */ }),
  );
  const user = userEvent.setup();
  const { unmount } = render(
    <ReaderView
      comic={comic}
      onBack={() => undefined}
      service={{
        scanChapters: async () => [
          { id: "local:a::第01话", comicId: "local:a", title: "第01话", path: "A",
            ordinal: 1, pageCount: 3, readProgressPage: 2, specialKind: "regular" },
          { id: "local:a::第02话", comicId: "local:a", title: "第02话", path: "B",
            ordinal: 2, pageCount: 1, readProgressPage: 0, specialKind: "regular" },
        ],
        listPages,
        saveProgress,
      }}
      toImageSrc={(path) => "asset://" + path}
    />,
  );
  expect(await screen.findByAltText("第01话 第 3 页")).toBeInTheDocument();
  await user.keyboard("{ArrowRight}");
  expect(listPages).toHaveBeenCalledWith("B");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 500));
  });
  const pending = saveProgress.mock.calls.slice();
  unmount();
  const exit = saveProgress.mock.calls.slice(pending.length);
  expect(pending).toEqual([[comic.id, "local:a::第01话", 2]]);
  expect(exit).toEqual([]);
});

const chapters: LocalChapter[] = ["A", "B", "C"].map((path, i) => ({
  id: path, comicId: comic.id, title: path, path, ordinal: i + 1,
  pageCount: 3, readProgressPage: i === 0 ? 2 : 0, specialKind: "regular",
}));

function makeService() {
  return {
    scanChapters: async () => chapters,
    listPages: async (path: string) => [path + "1", path + "2", path + "3"],
    saveProgress: vi.fn().mockResolvedValue(undefined),
    recordTelemetry: vi.fn().mockResolvedValue(undefined),
  };
}

it("切章失败后不会显示上一话图片或上报新话的驻留时间，返回仅提交成功位置", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const service = makeService();
  const list = service.listPages;
  service.listPages = (path) => path === "B" ? Promise.reject(new Error("加载失败")) : list(path);
  const back = vi.fn();
  const { unmount } = render(<ReaderView comic={comic} service={service} onBack={back} />);
  await screen.findByAltText("A 第 3 页");
  fireEvent.click(screen.getByLabelText("切换下一话"));
  await screen.findByText("加载失败");
  expect(screen.queryByAltText("B 第 3 页")).toBeNull();
  await act(() => vi.advanceTimersByTimeAsync(2000));
  fireEvent.click(screen.getByLabelText("返回书库"));
  unmount();
  expect(back).toHaveBeenCalledOnce();
  expect(service.saveProgress.mock.calls).toEqual([[comic.id, "A", 2]]);
  expect(service.recordTelemetry.mock.calls.some(([, chapter]) => chapter === "B")).toBe(false);
});

it("连续切入相同页数的章节时只接受最后一次加载", async () => {
  const service = makeService();
  let resolveB!: (pages: string[]) => void;
  const list = service.listPages;
  service.listPages = (path) => path === "B" ? new Promise((resolve) => { resolveB = resolve; }) : list(path);
  const { unmount } = render(<ReaderView comic={comic} service={service} />);
  await screen.findByAltText("A 第 3 页");
  fireEvent.click(screen.getByLabelText("切换下一话"));
  fireEvent.click(screen.getByLabelText("切换下一话"));
  await screen.findByAltText("C 第 1 页");
  await act(async () => resolveB(await list("B")));
  expect(screen.getByAltText("C 第 1 页")).toHaveAttribute("src", "asset://C1");
  unmount();
  expect(service.saveProgress.mock.calls).toEqual([[comic.id, "A", 2], [comic.id, "C", 0]]);
});

it.each([true, false])("同书进度冲突在决定前暂停保存，跳到另一设备 = %s", async (jump) => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const service = makeService();
  const { rerender, unmount } = render(<ReaderView comic={comic} service={service} />);
  await screen.findByAltText("A 第 3 页");
  rerender(<ReaderView comic={comic} service={service}
    remoteProgress={{ comicId: comic.id, chapterId: "B", pageIndex: 1 }} />);
  await act(() => vi.advanceTimersByTimeAsync(500));
  expect(service.saveProgress).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText(jump ? "跳到另一设备位置" : "继续本机"));
  await screen.findByAltText(jump ? "B 第 2 页" : "A 第 3 页");
  unmount();
  expect(service.saveProgress.mock.calls).toEqual(jump ? [] : [[comic.id, "A", 2]]);
});
