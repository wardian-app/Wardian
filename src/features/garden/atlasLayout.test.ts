import { describe, expect, it } from "vitest";
import { buildAtlas, visiblePlots, type AtlasAgent } from "./atlasLayout";
import { fitAtlas } from "./useAtlasCamera";
import { landmarkCandidates, placeLandmarks } from "./atlasLandmarks";

const seed = (i: number): AtlasAgent => ({
  id: String(i), label: `Sprout ${i}`, role: "Designer", folder: "/example/orchard",
  status: i % 3 === 0 ? "Action Needed" : "Processing...",
});

describe("Garden overview geography", () => {
  it("keeps distinct, separated names and the urgent outlier on a skewed map at fit", () => {
    const roster = Array.from({ length: 10000 }, (_, i) => ({
      ...seed(i), folder: i < 9500 ? "/example/nursery" : `/example/grove-${i % 101}`,
      status: i === 9999 ? "Error" : "Idle",
    }));
    const atlas = buildAtlas(roster, [], undefined);
    const reordered = buildAtlas(roster.reverse(), [], undefined, atlas.plan);
    for (const size of [{ width: 390, height: 640 }, { width: 1120, height: 720 }]) {
      const fit = fitAtlas(atlas.bounds, size);
      const pins = placeLandmarks(landmarkCandidates(atlas, "Activity"), fit, size);
      expect(pins[0].plot.statuses.has("Error")).toBe(true);
      expect(new Set(pins.map(pin => pin.plot.members[0].district)).size).toBeGreaterThanOrEqual(3);
      expect(pins.map(pin => pin.plot.id)).toEqual(
        placeLandmarks(landmarkCandidates(reordered, "Activity"), fit, size).map(pin => pin.plot.id));
      for (const [index, pin] of pins.entries()) {
        expect(pin.left).toBeGreaterThanOrEqual(0);
        expect(pin.left + pin.width).toBeLessThanOrEqual(size.width);
        expect(pin.top).toBeGreaterThanOrEqual(0);
        expect(pin.top + 44).toBeLessThanOrEqual(size.height);
        for (const other of pins.slice(index + 1)) {
          expect(pin.left + pin.width <= other.left || other.left + other.width <= pin.left
            || Math.abs(pin.top - other.top) >= 44).toBe(true);
        }
      }
    }
  });

  it("reserves surviving seats across vacancies, filtering and a new district without leaking filtered contacts", () => {
    const roster = Array.from({ length: 100 }, (_, i) => seed(i));
    const team = { id: "field", name: "Field", agentIds: ["0", "1", "2"] };
    const initial = buildAtlas(roster, [team], undefined, undefined, { "team:field": 2 });
    expect(initial.plan.slots.get("team:field")).toBe(2);
    const churn = [...roster.slice(1).reverse(), { ...seed(100), folder: "/example/new" }, seed(-1)];
    const next = buildAtlas(churn, [team], undefined, initial.plan);
    expect(next.members.get("1")).toEqual(initial.members.get("1"));
    expect(next.members.get("99")).toEqual(initial.members.get("99"));
    const masked = buildAtlas(churn, [team], new Set(["1", "99"]), next.plan, {},
      [{ a: "1", b: "2", active_ask: true, awaiting_reply_from: "1", last_message_at: "2026-01-01" }],
      new Map([["2", 1], ["99", 3]]));
    expect(masked.bounds).toEqual(next.bounds);
    expect(masked.total.counts).toEqual({ Communication: 0, Activity: 1, Attention: 1, Changes: 1 });
    expect(masked.links).toHaveLength(0);
    expect(masked.members.get("1")).toEqual(initial.members.get("1"));
    expect(buildAtlas(churn, [team], undefined, masked.plan).members).toEqual(next.members);
  });

  it("fits all ten thousand agents and visits only local plots at individual scale", () => {
    const atlas = buildAtlas(Array.from({ length: 10000 }, (_, i) => seed(i)), [], undefined);
    const size = { width: 390, height: 640 };
    const fit = fitAtlas(atlas.bounds, size);
    expect(fit.scale).toBeLessThan(.04);
    const plots = [...visiblePlots(atlas, fit, size)];
    expect(plots.reduce((n, plot) => n + plot.members.length, 0)).toBe(10000);
    for (const plot of plots) {
      expect(Math.abs(plot.x * fit.scale + fit.position.x - size.width / 2)).toBeLessThan(size.width / 2);
      expect(Math.abs(plot.y * fit.scale + fit.position.y - size.height / 2)).toBeLessThan(size.height / 2);
    }
    const close = [...visiblePlots(atlas, { scale: 2, position: { x: 100, y: 200 } }, size)];
    expect(close.length).toBeLessThan(10);
    expect(close.some(plot => plot.members.some(member => member.id === "0"))).toBe(true);
  });
});
