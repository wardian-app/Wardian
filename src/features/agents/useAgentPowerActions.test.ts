import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useAgentPowerActions } from "./useAgentPowerActions";

describe("useAgentPowerActions", () => {
  beforeEach(() => { vi.spyOn(console, "error").mockImplementation(() => {}); });
  afterEach(() => { vi.restoreAllMocks(); });

  it("ignores the late rejection of a pause that a newer pause replaced", async () => {
    let rejectFirst!: (reason: string) => void;
    const pause = vi.fn()
      .mockReturnValueOnce(new Promise<void>((_, reject) => { rejectFirst = reject; }))
      .mockResolvedValue(undefined);
    const { result } = renderHook(() => useAgentPowerActions(pause, vi.fn()));

    let first!: Promise<void>;
    act(() => { first = result.current.onPause("agent-1"); });
    await act(() => result.current.onPause("agent-1"));
    await act(async () => {
      rejectFirst("saved conversation is in use");
      await first;
    });

    expect(pause).toHaveBeenCalledTimes(2);
    expect(result.current.failures).toEqual([]);
  });

  it("keeps the failure of the latest pause when an older one succeeds late", async () => {
    let resolveFirst!: () => void;
    const pause = vi.fn()
      .mockReturnValueOnce(new Promise<void>((resolve) => { resolveFirst = resolve; }))
      .mockRejectedValue("saved conversation is in use");
    const { result } = renderHook(() => useAgentPowerActions(pause, vi.fn()));

    let first!: Promise<void>;
    act(() => { first = result.current.onPause("agent-1"); });
    await act(() => result.current.onPause("agent-1"));
    await act(async () => {
      resolveFirst();
      await first;
    });

    expect(result.current.failures).toHaveLength(1);
  });

  it.each([
    ["cannot pause agent A while its saved conversation is in use by x y (lifecycle_transition)", "busy"],
    ["cannot pause agent A while its saved conversation is in use by x y (uncertain_previous_provider); exact old-provider exit evidence is unavailable", "unverified"],
    ["The earlier runtime stop is still unconfirmed", "unverified"],
    ["Verify the previous runtime stopped before resuming", "unverified"],
    ["disk full", "other"],
  ])("classifies %s", async (error, reason) => {
    const { result } = renderHook(() => useAgentPowerActions(vi.fn().mockRejectedValue(error), vi.fn()));
    await act(() => result.current.onPause("agent-1"));
    expect(result.current.failures).toEqual([{ session_id: "agent-1", action: "pause", reason }]);
  });
});
