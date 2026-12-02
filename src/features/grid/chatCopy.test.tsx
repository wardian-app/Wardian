import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { ChatRowActions, CopyIconButton, type ChatCopyAction } from "./chatCopy";

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn() }));

beforeEach(() => { vi.mocked(writeText).mockReset().mockResolvedValue(); });
afterEach(() => { vi.restoreAllMocks(); });

function Bubble({ value, secondAction = false }: { value: ChatCopyAction["value"]; secondAction?: boolean }) {
  const actions = [{ label: "Copy message", value }];
  if (secondAction) actions.push({ label: "Copy changed file paths", value: "src/example.ts" });
  return <ChatRowActions actions={actions}>{(anchor) => <div {...anchor}>Message bubble</div>}</ChatRowActions>;
}

const bubble = () => screen.getByText("Message bubble");
const openMenu = () => fireEvent.contextMenu(bubble());

describe("ChatRowActions keyboard navigation", () => {
  it("restores focus from a copy item and supports keyboard reopening", async () => {
    const user = userEvent.setup();
    render(<Bubble value="Hello" secondAction />);
    const trigger = screen.getByRole("button", { name: "Message actions" });
    trigger.focus();
    await user.keyboard("{Shift>}{F10}{/Shift}");
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("menuitem", { name: "Copy message" })).toHaveFocus();
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: "Copy changed file paths" })).toHaveFocus();
    await user.keyboard("{Home}");
    expect(screen.getByRole("menuitem", { name: "Copy message" })).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(trigger).toHaveFocus();
    await user.keyboard("{ContextMenu}");
    expect(screen.getByRole("menu")).toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(trigger).toHaveFocus();
  });

  it("does not steal focus when Escape dismisses a menu from elsewhere", async () => {
    const user = userEvent.setup();
    render(<><Bubble value="Hello" /><button>Elsewhere</button></>);
    const trigger = screen.getByRole("button", { name: "Message actions" });
    await user.tab();
    expect(trigger).toHaveFocus();
    await user.keyboard("{Enter}");
    const elsewhere = screen.getByRole("button", { name: "Elsewhere" });
    elsewhere.focus();
    expect(elsewhere).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(elsewhere).toHaveFocus();
  });
});

describe("gesture-lazy copy values", () => {
  it("does not resolve during render or menu opening and uses the latest value on a gesture", async () => {
    const user = userEvent.setup();
    const oldValue = vi.fn(() => "old row");
    const currentValue = vi.fn(() => "current row");
    const view = render(<Bubble value={oldValue} />);
    openMenu();
    view.rerender(<Bubble value={currentValue} />);
    expect(oldValue).not.toHaveBeenCalled();
    expect(currentValue).not.toHaveBeenCalled();
    await user.click(screen.getByRole("menuitem", { name: "Copy message" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("current row"));
    expect(oldValue).not.toHaveBeenCalled();
    expect(currentValue).toHaveBeenCalledTimes(1);
  });

  it.each(["direct", "menu"])("resolves once for the %s gesture including browser fallback", async (gesture) => {
    const user = userEvent.setup();
    const browserWrite = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue();
    vi.mocked(writeText).mockRejectedValue(new Error("Native clipboard unavailable"));
    const value = vi.fn(() => "exact bytes\nincluding order\n");
    render(gesture === "menu" ? <Bubble value={value} /> : <CopyIconButton label="Copy message" value={value} />);
    if (gesture === "menu") openMenu();
    expect(value).not.toHaveBeenCalled();
    await user.click(screen.getByRole(gesture === "menu" ? "menuitem" : "button", { name: "Copy message" }));
    await waitFor(() => expect(browserWrite).toHaveBeenCalledWith("exact bytes\nincluding order\n"));
    expect(value).toHaveBeenCalledTimes(1);
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(browserWrite).toHaveBeenCalledTimes(1);
    expect(screen.getByRole(gesture === "menu" ? "menuitem" : "button", { name: "Copy message copied" })).toBeInTheDocument();
  });

  it.each(["direct", "menu"])("reports factory errors and recovers on the next %s gesture", async (gesture) => {
    const user = userEvent.setup();
    const value = vi.fn<() => string>().mockImplementationOnce(() => { throw new Error("Formatting failed"); })
      .mockReturnValue("recovered");
    render(gesture === "menu" ? <Bubble value={value} /> : <CopyIconButton label="Copy message" value={value} />);
    if (gesture === "menu") openMenu();
    const role = gesture === "menu" ? "menuitem" : "button";
    await user.click(screen.getByRole(role, { name: "Copy message" }));
    expect(screen.getByRole(role, { name: "Copy message failed" })).toBeInTheDocument();
    expect(writeText).not.toHaveBeenCalled();
    await user.click(screen.getByRole(role, { name: "Copy message failed" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("recovered"));
    expect(value).toHaveBeenCalledTimes(2);
    expect(screen.getByRole(role, { name: "Copy message copied" })).toBeInTheDocument();
  });

  it.each([false, true])("keeps an empty %s-factory value a no-op", async (factory) => {
    const user = userEvent.setup();
    const empty = vi.fn(() => "");
    render(<Bubble value={factory ? empty : ""} />);
    openMenu();
    await user.click(screen.getByRole("menuitem", { name: "Copy message" }));
    expect(writeText).not.toHaveBeenCalled();
    expect(empty).toHaveBeenCalledTimes(factory ? 1 : 0);
    expect(screen.getByRole("menuitem", { name: "Copy message" })).toBeInTheDocument();
  });
});
