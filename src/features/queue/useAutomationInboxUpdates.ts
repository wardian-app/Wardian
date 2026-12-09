import { listen } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { useQueueStore } from "../../store/useQueueStore";
import type { QueueItem } from "../../types";
import { dispatchQueueNotification } from "./queueNotifications";

type AutomationInboxUpdate = {
  automation_id: string;
  run_instance_id: string;
  automation_name: string;
  status: "awaiting_approval" | "completed" | "failed";
  error?: string;
  summary?: string;
  automation_agent?: QueueItem["automation_agent"];
  approval_prompt?: string;
  updated_at?: string;
};

/** Reconcile workflow items and alert only for live automation updates. */
export function useAutomationInboxUpdates() {
  useEffect(() => {
    const approvalNotifications = new Map<string, string>();
    const unlisten = listen<AutomationInboxUpdate>("automation-inbox-updated", ({ payload: update }) => {
      const { preferences, loadItems, addAutomationCompletion } = useQueueStore.getState();
      const runKey = JSON.stringify([update.automation_id, update.run_instance_id]);
      if (update.status === "awaiting_approval") {
        if (update.approval_prompt !== undefined && update.updated_at && approvalNotifications.get(runKey) !== update.updated_at) {
          approvalNotifications.set(runKey, update.updated_at);
          void dispatchQueueNotification({
            id: runKey,
            type: "approval_request",
            timestamp: Date.parse(update.updated_at),
            read: false,
            automation_name: update.automation_name,
            automation_agent: update.automation_agent,
            summary: update.approval_prompt,
          }, preferences);
        }
        void loadItems();
        return;
      }
      approvalNotifications.delete(runKey);
      addAutomationCompletion({
        automation_id: update.automation_id,
        run_instance_id: update.run_instance_id,
        status: update.status,
        error: update.error,
        summary: update.summary,
        automation_agent: update.automation_agent,
      }, update.automation_name);
    });
    return () => {
      void unlisten.then((cleanup) => cleanup());
    };
  }, []);
}
