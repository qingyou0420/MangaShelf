import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Select } from "./Select";

const sampleOptions = [
  { value: "contain", label: "适应" },
  { value: "width", label: "宽度" },
  { value: "height", label: "高度" },
  { value: "original", label: "原图" },
] as const;

describe("Select keyboard navigation", () => {
  afterEach(() => {
    cleanup();
  });
  it("opens on ArrowDown, navigates with ArrowDown/ArrowUp/Home/End, and selects on Enter", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    render(
      <Select
        label="页面适配"
        value="contain"
        options={[...sampleOptions]}
        onChange={onChange}
      />,
    );

    const combobox = screen.getByRole("combobox", { name: "页面适配" });
    combobox.focus();
    expect(combobox).toHaveAttribute("aria-expanded", "false");

    // ArrowDown opens menu at currently selected option ("适应")
    await user.keyboard("{ArrowDown}");
    expect(combobox).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("listbox", { name: "页面适配" })).toBeInTheDocument();

    // Move down twice ("适应" -> "宽度" -> "高度"), then back up once ("宽度")
    await user.keyboard("{ArrowDown}{ArrowDown}{ArrowUp}");
    const widthOption = screen.getByRole("option", { name: "宽度" });
    expect(widthOption).toHaveClass("highlighted");
    expect(combobox).toHaveAttribute("aria-activedescendant", widthOption.id);

    // End jumps to last option ("原图"), Home jumps back to first ("适应")
    await user.keyboard("{End}");
    expect(screen.getByRole("option", { name: "原图" })).toHaveClass(
      "highlighted",
    );
    await user.keyboard("{Home}");
    expect(screen.getByRole("option", { name: "适应" })).toHaveClass(
      "highlighted",
    );

    // ArrowUp wraps around from first to last ("原图"), then Enter commits
    await user.keyboard("{ArrowUp}{Enter}");
    expect(onChange).toHaveBeenCalledWith("original");
    expect(combobox).toHaveAttribute("aria-expanded", "false");
    expect(combobox).toHaveFocus();
  });

  it("closes without changing value and restores focus on Escape", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    render(
      <Select
        label="界面外观"
        value="light"
        options={[
          { value: "light", label: "浅色" },
          { value: "dark", label: "夜间" },
        ]}
        onChange={onChange}
      />,
    );

    const combobox = screen.getByRole("combobox", { name: "界面外观" });
    await user.click(combobox);
    expect(screen.getByRole("listbox", { name: "界面外观" })).toBeInTheDocument();

    await user.keyboard("{ArrowDown}{Escape}");
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    expect(combobox).toHaveAttribute("aria-expanded", "false");
    expect(combobox).toHaveFocus();
  });
});
