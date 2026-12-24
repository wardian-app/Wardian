import { act, renderHook, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { afterEach, expect, test, vi } from "vitest";
import { useDesktopDraftPresence } from "./useDraftPresence";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
  localStorage.clear();
  vi.resetAllMocks();
});

test("a returning editor must obtain a new claim and retain it if its draft survives detachment", async () => {
  window.__TAURI_INTERNALS__ = {};
  let acknowledge: () => void = () => undefined;
  vi.mocked(invoke).mockResolvedValueOnce(undefined).mockResolvedValueOnce(undefined)
    .mockImplementationOnce(() => new Promise<void>((resolve) => { acknowledge = resolve; }));
  const { result, rerender, unmount } = renderHook(
    ({ visible, dirty }) => useDesktopDraftPresence("agent", 7, visible, dirty, true),
    { initialProps: { visible: true, dirty: false } },
  );
  await waitFor(() => expect(result.current.reason).toBeNull());
  rerender({ visible: false, dirty: false });
  await waitFor(() => expect(invoke).toHaveBeenNthCalledWith(2, "update_chat_draft_presence", {
    sessionId: "agent", runtimeGeneration: 7,
    presentationId: expect.any(String), attached: false,
  }));
  rerender({ visible: true, dirty: false });
  expect(result.current.reason).toBe("Preparing message composer…");
  await act(async () => acknowledge());
  expect(result.current.reason).toBeNull();
  rerender({ visible: false, dirty: true });
  unmount();
  await act(async () => {});
  expect(invoke).toHaveBeenCalledTimes(3);
  const first = vi.mocked(invoke).mock.calls[0][1];
  expect(vi.mocked(invoke).mock.calls[1][1]).toEqual({ ...first, attached: false });
  expect(vi.mocked(invoke).mock.calls[2][1]).not.toEqual(first);
});
