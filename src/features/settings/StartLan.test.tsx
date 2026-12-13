import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { configureLanServer, getLanServerStatus } from "../../lib/api";
import { defaultLibraryPaths } from "../../lib/defaults";
import { SettingsView } from "./SettingsView";

vi.mock("../../lib/api", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../lib/api")>(),
  getDesktopIntegrationPrefs: vi.fn().mockResolvedValue({
    closeToTray: true, autoStart: false, startMinimizedToTray: true,
  }),
  listenWebpSlimProgress: vi.fn().mockResolvedValue(() => undefined),
  getLanServerStatus: vi.fn(),
  configureLanServer: vi.fn(),
}));

afterEach(cleanup);

it("服务状态加载完毕后，启动按钮应显式请求启用", async () => {
  const user = userEvent.setup();
  const stopped = {
    running: false, port: 19876, pinEnabled: false, pin: null,
    allowProgressSync: false, urls: [], opdsUrls: [], lastError: null,
  };
  vi.mocked(getLanServerStatus).mockResolvedValue(stopped);
  vi.mocked(configureLanServer).mockImplementation(async (config) => ({
    ...stopped, running: config.enabled,
  }));
  render(
    <SettingsView
      paths={defaultLibraryPaths}
      appVersion="4.2.1"
      updatePolicy={{ offlineMode: true, skipTankobonAutoUpdate: true }}
    />,
  );
  // 等待端口回填，排除组件首次加载、状态为空时的另一条分支。
  await screen.findByDisplayValue("19876");
  await user.click(screen.getByRole("button", { name: "启动局域网服务" }));
  expect(vi.mocked(configureLanServer).mock.calls[0][0].enabled).toBe(true);
});
