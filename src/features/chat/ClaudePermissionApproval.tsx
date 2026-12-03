import { FileText, GitCompare, PlugZap, Terminal, Wrench } from "lucide-react";

import type { ApprovalChoice } from "../grid/approvalChoices";

export type ClaudePermissionToolKind = "command" | "file_edit" | "file_read" | "mcp" | "other";

const CONTROL_NAMES = new Map<number, string>([
  [0x00, "NUL"], [0x01, "SOH"], [0x02, "STX"], [0x03, "ETX"],
  [0x04, "EOT"], [0x05, "ENQ"], [0x06, "ACK"], [0x07, "BEL"],
  [0x08, "BS"], [0x09, "TAB"], [0x0a, "LF"], [0x0b, "VT"],
  [0x0c, "FF"], [0x0d, "CR"], [0x0e, "SO"], [0x0f, "SI"],
  [0x10, "DLE"], [0x11, "DC1"], [0x12, "DC2"], [0x13, "DC3"],
  [0x14, "DC4"], [0x15, "NAK"], [0x16, "SYN"], [0x17, "ETB"],
  [0x18, "CAN"], [0x19, "EM"], [0x1a, "SUB"], [0x1b, "ESC"],
  [0x1c, "FS"], [0x1d, "GS"], [0x1e, "RS"], [0x1f, "US"],
  [0x7f, "DEL"], [0x80, "PAD"], [0x81, "HOP"], [0x82, "BPH"],
  [0x83, "NBH"], [0x84, "IND"], [0x85, "NEL"], [0x86, "SSA"],
  [0x87, "ESA"], [0x88, "HTS"], [0x89, "HTJ"], [0x8a, "VTS"],
  [0x8b, "PLD"], [0x8c, "PLU"], [0x8d, "RI"], [0x8e, "SS2"],
  [0x8f, "SS3"], [0x90, "DCS"], [0x91, "PU1"], [0x92, "PU2"],
  [0x93, "STS"], [0x94, "CCH"], [0x95, "MW"], [0x96, "SPA"],
  [0x97, "EPA"], [0x98, "SOS"], [0x99, "SGCI"], [0x9a, "SCI"],
  [0x9b, "CSI"], [0x9c, "ST"], [0x9d, "OSC"], [0x9e, "PM"],
  [0x9f, "APC"],
]);

const INVISIBLE_NAMES = new Map<number, string>([
  [0x00a0, "NO-BREAK SPACE"], [0x00ad, "SOFT HYPHEN"],
  [0x034f, "COMBINING GRAPHEME JOINER"], [0x061c, "ARABIC LETTER MARK"],
  [0x115f, "HANGUL CHOSEONG FILLER"], [0x1160, "HANGUL JUNGSEONG FILLER"],
  [0x17b4, "KHMER VOWEL INHERENT AQ"], [0x17b5, "KHMER VOWEL INHERENT AA"],
  [0x180e, "MONGOLIAN VOWEL SEPARATOR"], [0x200b, "ZERO WIDTH SPACE"],
  [0x200c, "ZERO WIDTH NON-JOINER"], [0x200d, "ZERO WIDTH JOINER"],
  [0x200e, "LEFT-TO-RIGHT MARK"], [0x200f, "RIGHT-TO-LEFT MARK"],
  [0x2028, "LINE SEPARATOR"], [0x2029, "PARAGRAPH SEPARATOR"],
  [0x202a, "LEFT-TO-RIGHT EMBEDDING"], [0x202b, "RIGHT-TO-LEFT EMBEDDING"],
  [0x202c, "POP DIRECTIONAL FORMATTING"], [0x202d, "LEFT-TO-RIGHT OVERRIDE"],
  [0x202e, "RIGHT-TO-LEFT OVERRIDE"], [0x202f, "NARROW NO-BREAK SPACE"],
  [0x205f, "MEDIUM MATHEMATICAL SPACE"], [0x2060, "WORD JOINER"],
  [0x2061, "FUNCTION APPLICATION"], [0x2062, "INVISIBLE TIMES"],
  [0x2063, "INVISIBLE SEPARATOR"], [0x2064, "INVISIBLE PLUS"],
  [0x2066, "LEFT-TO-RIGHT ISOLATE"], [0x2067, "RIGHT-TO-LEFT ISOLATE"],
  [0x2068, "FIRST STRONG ISOLATE"], [0x2069, "POP DIRECTIONAL ISOLATE"],
  [0x3000, "IDEOGRAPHIC SPACE"], [0xfeff, "BYTE ORDER MARK"],
]);

const SPACE_NAMES = [
  "EN QUAD", "EM QUAD", "EN SPACE", "EM SPACE", "THREE-PER-EM SPACE",
  "FOUR-PER-EM SPACE", "SIX-PER-EM SPACE", "FIGURE SPACE", "PUNCTUATION SPACE",
  "THIN SPACE", "HAIR SPACE",
];

export function formatApprovalInput(value: unknown): string {
  const visible = (current: unknown): unknown => {
    if (typeof current === "string") return Array.from(current, visibleCharacter).join("");
    if (Array.isArray(current)) return current.map(visible);
    if (typeof current === "object" && current !== null) {
      return Object.fromEntries(Object.entries(current).map(([key, item]) => [visible(key), visible(item)]));
    }
    return current;
  };
  return JSON.stringify(visible(value), null, 2) ?? "";
}

/** Make hidden characters visible inside JSON strings without parsing numeric lexemes. */
export function formatApprovalInputJson(serialized: string): string {
  // Decode only string tokens. Numbers, including exponents, stay verbatim.
  return serialized.replace(/"(?:\\[\s\S]|[^"\\])*"/g, (token) =>
    JSON.stringify(Array.from(JSON.parse(token) as string, visibleCharacter).join("")));
}

function visibleCharacter(character: string): string {
  const codePoint = character.codePointAt(0) ?? 0;
  if (character === "%") return "%%";
  const controlName = CONTROL_NAMES.get(codePoint);
  if (controlName) return `%u{${codePoint.toString(16).toUpperCase().padStart(4, "0")}}[${controlName}]`;
  const invisibleName = INVISIBLE_NAMES.get(codePoint);
  if (invisibleName) return `%u{${codePoint.toString(16).toUpperCase().padStart(4, "0")}}[${invisibleName}]`;
  if (codePoint >= 0x2000 && codePoint <= 0x200a) {
    return `%u{${codePoint.toString(16).toUpperCase().padStart(4, "0")}}[${SPACE_NAMES[codePoint - 0x2000]}]`;
  }
  if (isUnlistedFormatCharacter(codePoint)) {
    return `%u{${codePoint.toString(16).toUpperCase()}}[FORMAT]`;
  }
  if (character === "<") return "%u{003C}[LESS-THAN SIGN]";
  if (character === ">") return "%u{003E}[GREATER-THAN SIGN]";
  return character;
}

function isUnlistedFormatCharacter(codePoint: number): boolean {
  return (codePoint >= 0x0600 && codePoint <= 0x0605)
    || codePoint === 0x06dd
    || codePoint === 0x070f
    || (codePoint >= 0x0890 && codePoint <= 0x0891)
    || codePoint === 0x08e2
    || (codePoint >= 0x202a && codePoint <= 0x202e)
    || (codePoint >= 0x2060 && codePoint <= 0x206f)
    || (codePoint >= 0xfff9 && codePoint <= 0xfffb)
    || codePoint === 0x110bd
    || codePoint === 0x110cd
    || (codePoint >= 0x13430 && codePoint <= 0x1343f)
    || (codePoint >= 0x1bca0 && codePoint <= 0x1bca3)
    || (codePoint >= 0x1d173 && codePoint <= 0x1d17a)
    || codePoint === 0xe0001
    || (codePoint >= 0xe0020 && codePoint <= 0xe007f);
}

function toolKindLabel(kind: ClaudePermissionToolKind): string {
  switch (kind) {
    case "command": return "Command";
    case "file_edit": return "File edit";
    case "file_read": return "File read";
    case "mcp": return "MCP";
    case "other": return "Other tool";
  }
}

function toolKindIcon(kind: ClaudePermissionToolKind) {
  switch (kind) {
    case "command": return Terminal;
    case "file_edit": return GitCompare;
    case "file_read": return FileText;
    case "mcp": return PlugZap;
    case "other": return Wrench;
  }
}

export function ClaudePermissionApproval({
  kind,
  toolName,
  text,
  tailText,
  omittedCharacters,
  requestInspectable,
  description,
  choices,
  approvalIsLive,
  isSubmitting,
  onSubmit,
}: {
  kind: ClaudePermissionToolKind;
  toolName: string;
  text: string;
  tailText: string | null;
  omittedCharacters: number;
  requestInspectable: boolean;
  description: string | null;
  choices: ApprovalChoice[];
  approvalIsLive: boolean;
  isSubmitting: boolean;
  onSubmit: (response: string) => void;
}) {
  const Icon = toolKindIcon(kind);
  const visible = text;
  const visibleTail = tailText;
  const omitted = tailText !== null ? omittedCharacters : 0;
  const requestComplete = requestInspectable && visible.trim().length > 0 && (visibleTail === null || omitted <= 0);

  return (
    <article
      className="chat-row chat-activity-row rounded border border-[color-mix(in_srgb,var(--color-wardian-warning),transparent_55%)] bg-[var(--color-wardian-card-bg-muted)] px-2.5 py-2"
      data-testid="claude-permission-approval"
    >
      <div className="flex min-w-0 items-start gap-2.5">
        <span
          className="mt-0.5 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded border border-[color-mix(in_srgb,var(--color-wardian-warning),transparent_42%)] bg-[color-mix(in_srgb,var(--color-wardian-warning),transparent_88%)] text-[var(--color-wardian-warning)]"
          aria-label={toolKindLabel(kind)}
          title={toolKindLabel(kind)}
        >
          <Icon className="h-3.5 w-3.5" aria-hidden="true" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="mb-1 flex min-w-0 items-baseline gap-2">
            <span className="min-w-0 break-all text-[12px] font-semibold leading-4 text-primary">{toolName}</span>
            <span className="shrink-0 text-[10px] text-muted-neutral">{toolKindLabel(kind)}</span>
          </div>
          {description ? <div className="mb-1 text-[11px] leading-4 text-muted-neutral">{description}</div> : null}
          <div className="max-h-40 overflow-auto rounded border border-wardian-light bg-[var(--color-wardian-card)] p-2 font-mono text-[11px] leading-4 text-primary">
            <pre className="whitespace-pre-wrap break-all">
              {visible}
              {visibleTail !== null ? (
                <>
                  {"\n"}
                  <span className="font-sans text-muted-neutral">
                    {omitted} characters in the middle are not shown. Review the full request in the terminal before responding.
                  </span>
                  {"\n"}
                  {visibleTail}
                </>
              ) : null}
            </pre>
          </div>
          <div className="mt-1 text-[10px] leading-4 text-muted-neutral">Scroll to inspect the request</div>
          <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
            <span className="mr-1 text-[11px] font-semibold text-[var(--color-wardian-warning)]">
              {!approvalIsLive
                ? "Approval no longer pending"
                : requestComplete
                  ? "Waiting for approval"
                  : "Review request in terminal before responding"}
            </span>
            {choices.map((choice) => (
              <button
                type="button"
                key={`${choice.value}-${choice.label}`}
                aria-label={`${approvalIsLive ? "Send approval response" : "Past approval choice"} ${choice.value}: ${choice.label}`}
                className="inline-flex max-w-full items-center gap-1.5 rounded border border-[color-mix(in_srgb,var(--color-wardian-warning),transparent_35%)] bg-[color-mix(in_srgb,var(--color-wardian-warning),transparent_88%)] px-2 py-1 text-left text-[11px] font-semibold leading-4 text-primary transition-colors hover:bg-[color-mix(in_srgb,var(--color-wardian-warning),transparent_80%)] disabled:cursor-not-allowed disabled:opacity-60"
                disabled={isSubmitting || !approvalIsLive || !requestComplete}
                onClick={() => onSubmit(choice.value)}
              >
                <span className="shrink-0 font-mono">{choice.value}</span>
                <span className="min-w-0 whitespace-normal break-words">{choice.label}</span>
              </button>
            ))}
          </div>
        </div>
      </div>
    </article>
  );
}
