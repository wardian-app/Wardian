import { useRef, type MouseEvent, type PointerEvent } from "react";
import type { GardenPosition } from "../garden/garden.types";
import { zoomAt, type FitTransform } from "../garden/gardenViewport";

function pointerFrame(points: ReadonlyMap<number, GardenPosition>) {
  const [first, second] = points.values();
  if (!first) return null;
  if (!second) return { centre: first, span: 0 };
  return {
    centre: { x: (first.x + second.x) / 2, y: (first.y + second.y) / 2 },
    span: Math.hypot(second.x - first.x, second.y - first.y),
  };
}

function localPoint(event: PointerEvent<HTMLDivElement>): GardenPosition {
  const rect = event.currentTarget.getBoundingClientRect();
  return { x: event.clientX - rect.left, y: event.clientY - rect.top };
}

/** Pan in screen pixels and hold the initial world point under the moving pinch centroid. */
export function useGardenTouch(getCamera: () => FitTransform | null, update: (camera: FitTransform) => void, bounds: { min: number; max: number }) {
  const pointers = useRef(new Map<number, GardenPosition>());
  const basis = useRef<{ frame: NonNullable<ReturnType<typeof pointerFrame>>; camera: FitTransform } | null>(null);
  const dragged = useRef(false);

  const rebase = () => {
    const frame = pointerFrame(pointers.current);
    const camera = getCamera();
    basis.current = frame && camera ? { frame, camera } : null;
  };
  const capture = (viewport: HTMLDivElement) => {
    for (const id of pointers.current.keys()) {
      if (!viewport.hasPointerCapture(id)) viewport.setPointerCapture(id);
    }
  };
  const endPointer = (event: PointerEvent<HTMLDivElement>) => {
    if (pointers.current.delete(event.pointerId)) rebase();
  };

  return {
    onPointerDown(event: PointerEvent<HTMLDivElement>) {
      if (event.button !== 0 || pointers.current.size >= 2) return;
      if (pointers.current.size === 0) dragged.current = false;
      pointers.current.set(event.pointerId, localPoint(event));
      rebase();
      if (pointers.current.size === 2) {
        dragged.current = true;
        capture(event.currentTarget);
      }
    },
    onPointerMove(event: PointerEvent<HTMLDivElement>) {
      const start = basis.current;
      if (!start || !pointers.current.has(event.pointerId)) return;
      pointers.current.set(event.pointerId, localPoint(event));
      const frame = pointerFrame(pointers.current);
      if (!frame) return;
      const dx = frame.centre.x - start.frame.centre.x;
      const dy = frame.centre.y - start.frame.centre.y;
      if (!dragged.current && Math.hypot(dx, dy) < 6) return;
      dragged.current = true;
      capture(event.currentTarget);
      const factor = start.frame.span > 0 ? frame.span / start.frame.span : 1;
      const zoomed = zoomAt(start.frame.centre, start.camera, factor, bounds);
      update({ scale: zoomed.scale, position: { x: zoomed.position.x + dx, y: zoomed.position.y + dy } });
    },
    onPointerUp: endPointer,
    onPointerCancel: endPointer,
    onPointerLeave(event: PointerEvent<HTMLDivElement>) {
      if (!event.currentTarget.hasPointerCapture(event.pointerId)) endPointer(event);
    },
    onLostPointerCapture(event: PointerEvent<HTMLDivElement>) {
      if (event.target === event.currentTarget) endPointer(event);
    },
    onClickCapture(event: MouseEvent<HTMLDivElement>) {
      if (dragged.current && event.detail !== 0) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
  };
}
