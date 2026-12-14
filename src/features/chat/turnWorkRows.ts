import { useMemo, useRef } from "react";
import type { AgentChatEvent } from "../../types";
import { toActivityBlock } from "../grid/activityBlocks";
import type { PresentedChatRow, PresentedWorkEntry } from "../grid/workLogPresentation";
import type { ChatTranscriptRowModel, TurnWorkRow } from "./chatTurns";
import { chatEventDisplayKey } from "./chatEventIdentity";
import { isApprovalEvent, isThinkingIndicator, stringMetadata, toolNameFromEvent, toolPresentation } from "./chatPresentation";
import { workKind } from "./TurnWorkLog";

type WorkGroup = Extract<PresentedChatRow, { kind: "work_group" }>;

const isPrompt = (row: ChatTranscriptRowModel) => row.kind === "event" && row.event.kind === "message" && row.event.role === "user";
const isAssistantMessage = (row: PresentedChatRow) =>
  row.kind === "event" && row.event.kind === "message" && row.event.role === "assistant"
  && row.event.metadata.provider_phase !== "commentary";

/** Evidence for a standalone answer, independent of request or turn membership. */
export function isArchiveAnswer(event: AgentChatEvent): boolean {
  return event.kind === "message" && event.role === "assistant"
    && event.metadata.chat_archive_positioned === true && event.metadata.chat_provisional !== true
    && event.metadata.generated !== true && event.metadata.optimistic !== true
    && (event.metadata.provider_phase === "final_answer"
      || (event.metadata.provider_phase == null && event.metadata.chat_archive_answer === true));
}
const isEndingNotice = (event: AgentChatEvent) => event.kind === "status" && (event.status === "failed" || event.status === "cancelled");
const isWorkContent = (row: ChatTranscriptRowModel): row is PresentedChatRow => row.kind === "work_group"
  || (row.kind === "event" && !isApprovalEvent(row.event) && !isEndingNotice(row.event) && !isThinkingIndicator(row.event));
const isStep = (row: PresentedChatRow) => row.kind === "work_group" || (row.event.kind !== "message" && row.event.kind !== "status");

export interface LegacyWorkItem {
  event: AgentChatEvent;
  entry?: PresentedWorkEntry;
  group?: WorkGroup;
}

/** Flatten the visible list while retaining each cohort for its original copy and viewport behavior. */
export function turnWorkItems(rows: PresentedChatRow[]): LegacyWorkItem[] {
  return rows.flatMap((row): LegacyWorkItem[] => row.kind === "event" ? [row]
    : row.entries.map((entry) => ({ event: entry.primary_event, entry, group: row })));
}

export function workItemEvents({ event, entry }: LegacyWorkItem): AgentChatEvent[] {
  return [event, ...(entry?.merged_result_events ?? [])];
}

/** Display keys of the events a row renders, for scroll anchoring and expansion memory. */
export function turnWorkAnchorKeys(row: TurnWorkRow): string[] {
  return turnWorkItems(row.rows).flatMap(workItemEvents).map(chatEventDisplayKey);
}

export const failedWorkEvent = (event: AgentChatEvent) => event.kind === "error" || event.status === "failed"
  || (event.exit_code != null && event.exit_code !== 0);

/** Use invocation fields for a concise label; result text and serialized payloads belong in output. */
export function describeWorkItem({ event, entry }: LegacyWorkItem, live = false): TurnWorkRow["latest_step"] {
  const name = toolNameFromEvent(event) ?? event.title ?? "";
  const presentation = toolPresentation(event, entry?.block ?? toActivityBlock(event));
  const category = presentation.kind === "diff" ? "edit" : presentation.kind === "file" ? "read" : presentation.kind;
  const kind = workKind(category, name);
  const input = event.metadata.tool_input;
  const fields = input && typeof input === "object" && !Array.isArray(input) ? input as Record<string, unknown> : {};
  const path = event.path || stringMetadata(fields, "file_path") || stringMetadata(fields, "path") || stringMetadata(event.metadata, "file_path");
  const command = event.command || stringMetadata(fields, "command");
  const active = live && !entry?.merged_result_events.length && event.exit_code == null
    && (event.status === "running" || event.status === "processing");
  const description = stringMetadata(fields, "description") ?? stringMetadata(event.metadata, "description");
  let label = entry?.title ?? presentation.title;
  if (description) label = description;
  else if (kind === "command" && command) label = `${active ? "Running" : "Ran"} ${command}`;
  else if (kind === "read" && path) label = `${active ? "Reading" : "Read"} ${path}`;
  else if (kind === "edit" && path) label = `${active ? "Editing" : "Edited"} ${path}`;
  else if (kind === "search" || kind === "web") {
    const query = stringMetadata(fields, "query") || stringMetadata(fields, "pattern");
    const url = stringMetadata(fields, "url");
    if (query) label = `${active ? "Searching" : "Searched"} for ${query}`;
    else if (url) label = `${active ? "Opening" : "Opened"} ${url}`;
  }
  const line = label.trim().split(/\r?\n/, 1)[0].trim();
  return { kind, label: /^[[{]/.test(line) || !line ? "Tool activity" : line.length > 100 ? line.slice(0, 99) + "…" : line };
}

/** Collapse work between prompts. An assistant message after the last step is the visible answer. */
export function withCollapsedTurnWork(rows: ChatTranscriptRowModel[], options: { has_older_events?: boolean } = {}): ChatTranscriptRowModel[] {
  const result: ChatTranscriptRowModel[] = [];
  let segment: ChatTranscriptRowModel[] = [];
  let prompt: AgentChatEvent | null = null;
  const flush = () => {
    const content = segment.filter(isWorkContent);
    const reversed = content.slice().reverse();
    const lastStep = reversed.findIndex(isStep);
    if (lastStep === -1) {
      result.push(...segment);
    } else {
      const answer = reversed.slice(0, lastStep).find(isAssistantMessage);
      const work = content.filter((row) => row !== answer);
      const items = turnWorkItems(work);
      const events = items.flatMap(workItemEvents);
      const steps = items.filter(({ event }) => event.kind !== "message" && event.kind !== "status");
      const id = chatEventDisplayKey(prompt ?? events[events.length - 1]);
      const times = [prompt, ...events, answer?.kind === "event" ? answer.event : null]
        .map((event) => Date.parse(event?.created_at ?? "")).filter(Number.isFinite);
      const leading = !prompt && options.has_older_events === true;
      const workRow: TurnWorkRow = { kind: "turn_work", id: `turn-work:${id}`, rows: work,
        step_count: steps.length, failed_step_count: steps.filter((item) => workItemEvents(item).some(failedWorkEvent)).length,
        latest_step: describeWorkItem(steps[steps.length - 1], true),
        started_at: !leading && times.length ? new Date(Math.min(...times)).toISOString() : null,
        duration_ms: !leading && times.length > 1 ? Math.max(...times) - Math.min(...times) : null,
        answered: Boolean(answer), leading, trailing: false };
      const members = new Set<ChatTranscriptRowModel>(work);
      for (const row of segment) {
        if (row === work[0]) result.push(workRow);
        else if (!members.has(row)) result.push(row);
      }
    }
    segment = [];
  };
  for (const row of rows) {
    if (isPrompt(row) || row.kind === "committed_turn") {
      flush();
      result.push(row);
      prompt = row.kind === "event" ? row.event : null;
    } else {
      segment.push(row);
      // A clipped request can leave its final message between two sets of steps.
      if (row.kind === "event" && isArchiveAnswer(row.event)) {
        flush();
        prompt = null;
      }
    }
  }
  flush();
  return result;
}

/** Mark the last collapsed work as possibly live when no later prompt or turn follows it. */
export function markTrailingTurnWork(rows: ChatTranscriptRowModel[]): ChatTranscriptRowModel[] {
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (isPrompt(row) || row.kind === "committed_turn" || (row.kind === "event" && isEndingNotice(row.event))) return rows;
    if (row.kind === "turn_work") {
      const next = rows.slice();
      next[index] = { ...row, trailing: true };
      return row.answered ? next : next.filter((item, position) =>
        position <= index || item.kind !== "event" || !isThinkingIndicator(item.event));
    }
  }
  return rows;
}

/**
 * Keep each collapsed turn's row identity while its events stay on screen. A
 * turn whose prompt is off-page is keyed by its latest step, which changes as
 * steps arrive and when an older page reveals the prompt; reusing the identity
 * of any overlapping event keeps the row mounted, so its open state and
 * scroll position survive.
 */
export function useStableTurnWorkIds(rows: ChatTranscriptRowModel[], scope: string): ChatTranscriptRowModel[] {
  const memory = useRef<{ scope: string; ids: ReadonlyMap<string, string> }>({ scope, ids: new Map() });
  return useMemo(() => {
    const previous = memory.current.scope === scope ? memory.current.ids : new Map<string, string>();
    // Rebuilt every pass from the rows on screen, so it stays within the
    // transcript's bounded window instead of growing with the conversation.
    const next = new Map<string, string>();
    const used = new Set<string>();
    const result = rows.map((row) => {
      if (row.kind !== "turn_work") return row;
      const keys = turnWorkAnchorKeys(row);
      const known = keys.map((key) => previous.get(key)).find((id): id is string => id !== undefined && !used.has(id));
      const id = known ?? (used.has(row.id) ? `${row.id}:${used.size}` : row.id);
      used.add(id);
      for (const key of keys) next.set(key, id);
      return id === row.id ? row : { ...row, id };
    });
    memory.current = { scope, ids: next };
    return result;
  }, [rows, scope]);
}
