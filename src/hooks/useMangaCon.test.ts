import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { getMangaConOverview, launchMangaConApp, listenMangaConWorkerEvent, stopMangaConApp } from "../lib/api";
import type { MangaConOverview } from "../lib/types";
import { AUTO_UPDATE_CHECK_INTERVAL_MS, useMangaCon } from "./useMangaCon";

vi.mock("../lib/api", () => ({
  getMangaConOverview: vi.fn(),
  launchMangaConApp: vi.fn().mockResolvedValue({ pid: 42 }),
  listenMangaConWorkerEvent: vi.fn().mockResolvedValue(() => undefined),
  stopMangaConApp: vi.fn(),
}));

function overview(databasePath: string, activeTasks = 0): MangaConOverview {
  return {
    databasePath,
    available: true,
    executableAvailable: false,
    executablePath: "",
    webpToPng: false,
    isProcessRunning: false,
    totalTrackedMangas: 0,
    maxUpdateTick: 0,
    pendingUpdates: [],
    localGapsCount: 0,
    localGaps: [],
    taskStatus: {
      totalTasks: 1,
      activeTasks,
      failedTasks: 0,
      finishedTasks: 1 - activeTasks,
      totalErrors: 0,
      recentTasks: [],
      affectedLocations: [databasePath],
    },
  };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.clearAllMocks();
});

it("ignores events from another database or an earlier worker generation", async () => {
  const databasePath = "E:\\Shelf\\library.sqlite";
  vi.mocked(getMangaConOverview).mockResolvedValue({ ...overview(databasePath), workerEpoch: 5 });
  const { result } = renderHook(() =>
    useMangaCon({ databasePath, offlineMode: true, onSyncLocations: vi.fn(), showToast: vi.fn() }),
  );
  await act(async () => {});
  const emit = vi.mocked(listenMangaConWorkerEvent).mock.calls[0][0];
  const event = { kind: "task-progress", databasePath: "e:/shelf/library.sqlite", workerEpoch: 5, isRunning: true };
  act(() => {
    emit({ ...event, databasePath: "e:/another/library.sqlite" });
    emit({ ...event, workerEpoch: 4 });
  });
  expect(result.current.overview?.isProcessRunning).toBe(false);
  act(() => emit(event));
  expect(result.current.overview?.isProcessRunning).toBe(true);
});

it("discards a delayed overview after switching shelves and schedules checks only for a ready online shelf", async () => {
  vi.useFakeTimers();
  let finishA!: (value: MangaConOverview) => void;
  vi.mocked(getMangaConOverview)
    .mockResolvedValue(overview("B", 1))
    .mockImplementationOnce(() => new Promise((resolve) => { finishA = resolve; }));
  const onSyncLocations = vi.fn();
  const showToast = vi.fn();
  const { rerender, result } = renderHook(
    (props) => useMangaCon({ ...props, onSyncLocations, showToast }),
    { initialProps: { databasePath: "A", policyLoaded: false, offlineMode: false } },
  );

  await act(async () => {
    rerender({ databasePath: "B", policyLoaded: true, offlineMode: true });
  });
  await act(async () => {
    finishA(overview("A"));
    await vi.advanceTimersByTimeAsync(AUTO_UPDATE_CHECK_INTERVAL_MS);
    await result.current.handleLaunchRemoteCheck();
  });
  expect(result.current.overview?.databasePath).toBe("B");
  expect(onSyncLocations).not.toHaveBeenCalled();
  expect(stopMangaConApp).not.toHaveBeenCalled();
  expect(launchMangaConApp).not.toHaveBeenCalled();

  vi.mocked(getMangaConOverview).mockResolvedValue(overview("A"));
  await act(async () => {
    rerender({ databasePath: "A", policyLoaded: true, offlineMode: false });
  });
  expect(result.current.overview?.databasePath).toBe("A");
  expect(launchMangaConApp).toHaveBeenCalledTimes(1);
  expect(launchMangaConApp).toHaveBeenCalledWith({ mangaConDatabasePath: "A", automatic: true });
  await act(async () => { await vi.advanceTimersByTimeAsync(AUTO_UPDATE_CHECK_INTERVAL_MS); });
  expect(launchMangaConApp).toHaveBeenCalledTimes(2);
  await act(async () => {
    rerender({ databasePath: "B", policyLoaded: false, offlineMode: false });
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(AUTO_UPDATE_CHECK_INTERVAL_MS); });
  expect(launchMangaConApp).toHaveBeenCalledTimes(2);
});
