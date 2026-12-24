import { useCallback, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { GARDEN_WHEEL_ZOOM_STEP, wheelZoomFactor } from "../../utils/wheelZoom";
import type { Atlas, AtlasMemory } from "./atlasLayout";
import type { Mark } from "./atlasPaint";
import type { GardenPosition } from "./garden.types";
import { zoomAt, type FitTransform, type ViewportSize } from "./gardenViewport";
import { useGardenCameraMotion } from "./useGardenCameraMotion";

export function fitAtlas(bounds: Atlas["bounds"], size: ViewportSize): FitTransform {
  const { left, right, top, bottom } = bounds;
  const scale = Math.min(.22, (size.width - 32) / (right - left), (size.height - 44) / (bottom - top));
  if (!Number.isFinite(left) || scale <= 0) return { scale: .2, position: { x: size.width / 2, y: size.height / 2 } };
  return { scale, position: { x: (size.width - (left + right) * scale) / 2, y: (size.height - (top + bottom) * scale) / 2 } };
}

function translate(camera: FitTransform, dx: number, dy: number): FitTransform {
  return { scale: camera.scale, position: { x: camera.position.x + dx, y: camera.position.y + dy } };
}

function gesture(points: Map<number, GardenPosition>) {
  const [a, b] = points.values();
  return b ? { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2, span: Math.hypot(a.x - b.x, a.y - b.y) } : { ...a, span: 0 };
}

/** One synchronous camera for wheel bursts, two-finger gestures and explicit navigation. */
export function useAtlasCamera(bounds: Atlas["bounds"], memory: AtlasMemory, activate: (mark?: Mark) => void) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const marks = useRef<Mark[]>([]);
  const pointers = useRef(new Map<number, GardenPosition>());
  const start = useRef<(GardenPosition & { tap?: () => void }) | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [camera, setCamera] = useState(memory.camera);
  const live = useRef(camera);
  const fit = fitAtlas(bounds, size);
  const centre = { x: size.width / 2, y: size.height / 2 };
  const publish = useCallback((next: FitTransform) => {
    live.current = memory.camera = next;
    setCamera(next);
  }, [memory]);
  const motion = useGardenCameraMotion(camera, publish);
  const { cancel } = motion;
  const history = memory.history ?? [];
  const { left, right, top, bottom } = bounds;
  useLayoutEffect(() => {
    const element = canvas.current!;
    const measure = () => {
      const width = element.clientWidth, height = element.clientHeight;
      if (!width || !height) return;
      const old = memory.size;
      const next = { width, height };
      if (old && live.current && (width !== old.width || height !== old.height)) {
        cancel();
        const adjust = (view: FitTransform) => translate(view, (width - old.width) / 2, (height - old.height) / 2);
        memory.history = memory.history?.map(adjust);
        publish(adjust(live.current));
      } else if (!live.current && Number.isFinite(left)) {
        publish(fitAtlas({ left, top, right, bottom }, next));
      }
      memory.size = next;
      setSize(next);
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [memory, publish, cancel, left, right, top, bottom]);

  const zoom = useCallback((point: GardenPosition, factor: number) => {
    if (!live.current) return;
    cancel();
    publish(zoomAt(point, live.current, factor, { min: Math.min(fit.scale, live.current.scale), max: 4 }));
  }, [publish, cancel, fit.scale]);
  useLayoutEffect(() => {
    const element = canvas.current!;
    const surface = element.parentElement!;
    const wheel = (event: WheelEvent) => {
      if (event.target !== element && !(event.target instanceof Element && event.target.closest(".atlas-landmark"))) return;
      event.preventDefault();
      const rect = element.getBoundingClientRect();
      zoom({ x: event.clientX - rect.left, y: event.clientY - rect.top },
        wheelZoomFactor(event.deltaY, event.deltaMode, GARDEN_WHEEL_ZOOM_STEP));
    };
    surface.addEventListener("wheel", wheel, { passive: false });
    return () => surface.removeEventListener("wheel", wheel);
  }, [zoom]);

  const focus = (target: GardenPosition, scale: number) => {
    if (live.current) memory.history = [...history.slice(-15), live.current];
    motion.move({ scale, position: { x: centre.x - target.x * scale, y: centre.y - target.y * scale } }, size);
    canvas.current?.focus({ preventScroll: true });
  };
  const back = () => {
    const prior = history[history.length - 1];
    memory.history = history.slice(0, -1);
    motion.move(prior ?? fit, size);
  };
  const reset = () => { memory.history = []; motion.move(fit, size); };
  const local = (event: PointerEvent<HTMLElement>) => {
    const rect = canvas.current!.getBoundingClientRect();
    return { x: event.clientX - rect.left, y: event.clientY - rect.top };
  };
  const hit = (point: GardenPosition) => {
    let best: Mark | undefined, distance = Infinity;
    for (const mark of marks.current) {
      const d = Math.hypot(mark.x - point.x, mark.y - point.y);
      if (d < distance && d <= mark.radius) { best = mark; distance = d; }
    }
    return best;
  };
  const onPointerDown = (event: PointerEvent<HTMLElement>, tap?: () => void) => {
    if (event.button !== 0 || pointers.current.size >= 2) return;
    cancel();
    // Landmarks share the canvas gesture, even if the pin vanishes mid-pinch.
    canvas.current!.setPointerCapture(event.pointerId);
    const point = local(event);
    pointers.current.set(event.pointerId, point);
    start.current = pointers.current.size === 1 ? { ...point, tap } : null;
  };
  const onPointerMove = (event: PointerEvent<HTMLCanvasElement>) => {
    const points = pointers.current;
    const point = local(event);
    if (!points.has(event.pointerId)) {
      const mark = hit(point);
      event.currentTarget.title = mark?.label ?? "";
      event.currentTarget.style.cursor = mark ? "pointer" : "grab";
      return;
    }
    if (!live.current) return;
    if (start.current && Math.hypot(point.x - start.current.x, point.y - start.current.y) < 5) return;
    start.current = null;
    const from = gesture(points);
    points.set(event.pointerId, point);
    const to = gesture(points);
    const moved = from.span && to.span ? zoomAt(from, live.current, to.span / from.span,
      { min: Math.min(fit.scale, live.current.scale), max: 4 }) : live.current;
    publish(translate(moved, to.x - from.x, to.y - from.y));
  };
  const release = (event: PointerEvent<HTMLCanvasElement>) => {
    if (!pointers.current.delete(event.pointerId)) return;
    if (event.type === "pointerup" && start.current) {
      if (start.current.tap) start.current.tap();
      else activate(hit(local(event)));
    }
    start.current = null;
  };
  const onKeyDown = (event: KeyboardEvent<HTMLCanvasElement>) => {
    if (!live.current) return;
    const steps: Record<string, [number, number]> = { ArrowLeft: [72, 0], ArrowRight: [-72, 0], ArrowUp: [0, 72], ArrowDown: [0, -72] };
    const step = steps[event.key];
    if (step) { cancel(); publish(translate(live.current, ...step)); }
    else if (event.key === "+" || event.key === "=") zoom(centre, 1.4);
    else if (event.key === "-") zoom(centre, 1 / 1.4);
    else if (event.key === "0") reset();
    else if (event.key === "Escape") back();
    else return;
    event.preventDefault();
  };
  return { canvas, marks, camera, size, fit, focus, back, reset, canGoBack: history.length > 0,
    zoom: (factor: number) => zoom(centre, factor),
    handlers: { onPointerDown, onPointerMove, onPointerUp: release, onPointerCancel: release, onLostPointerCapture: release, onKeyDown } };
}
