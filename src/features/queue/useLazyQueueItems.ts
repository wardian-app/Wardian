import { useCallback, useEffect, useMemo, useState, type UIEvent } from "react";

const INITIAL_QUEUE_RENDER_LIMIT = 20;
const QUEUE_RENDER_CHUNK_SIZE = 20;
const QUEUE_LOAD_MORE_THRESHOLD_PX = 160;

/**
 * Limits the rendered window for each filter. Status updates may reorder or
 * remove items without resetting the window containing pending decisions.
 */
export function useLazyQueueItems<T>(items: T[], key: string) {
  const [progress, setProgress] = useState({ key, limit: INITIAL_QUEUE_RENDER_LIMIT });
  const renderLimit = progress.key === key ? progress.limit : INITIAL_QUEUE_RENDER_LIMIT;

  useEffect(() => {
    setProgress({ key, limit: INITIAL_QUEUE_RENDER_LIMIT });
  }, [key]);

  const loadMore = useCallback(() => {
    setProgress((current) => {
      if (current.key !== key || current.limit >= items.length) return current;
      return {
        key,
        limit: Math.min(items.length, current.limit + QUEUE_RENDER_CHUNK_SIZE),
      };
    });
  }, [items.length, key]);

  const loadMoreOnScroll = useCallback((event: UIEvent<HTMLElement>) => {
    const { clientHeight, scrollHeight, scrollTop } = event.currentTarget;
    if (scrollHeight - scrollTop - clientHeight <= QUEUE_LOAD_MORE_THRESHOLD_PX) {
      loadMore();
    }
  }, [loadMore]);

  return {
    hasMore: renderLimit < items.length,
    loadMore,
    loadMoreOnScroll,
    renderedItems: useMemo(
      () => items.slice(0, Math.min(renderLimit, items.length)),
      [items, renderLimit],
    ),
  };
}
