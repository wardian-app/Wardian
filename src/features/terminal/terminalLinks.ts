import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { Terminal, ILink, IBufferLine } from "@xterm/xterm";
import type { ExternalEditorSetting } from "../../types/settings";

export type ExternalEditorLaunchSettings = {
  external_editor: ExternalEditorSetting;
  external_editor_custom_executable: string | null;
};

export type TerminalDetectedLink = {
  kind: "url" | "file";
  text: string;
  target: string;
  startIndex: number;
};

export type TerminalLinkProviderOptions = {
  getBasePath?: () => string | null | undefined;
  getExternalEditor?: () => ExternalEditorLaunchSettings;
  /** Restrict a renderer to browser-safe HTTP(S) links and omit file links. */
  httpOnly?: boolean;
  onOpenError?: (message: string) => void;
  openFile?: (path: string, editor: ExternalEditorLaunchSettings) => Promise<void>;
  openUrl?: (url: string) => Promise<void>;
  validateFile?: (path: string) => Promise<boolean>;
};

type WrappedTerminalLine = {
  cells: Array<{ x: number; y: number }>;
  text: string;
};

export type TerminalProviderLinkSnapshot = {
  kind: TerminalDetectedLink["kind"];
  range: ILink["range"];
  target: string;
  text: string;
};

const URL_PATTERN = /\bhttps?:\/\/[^\s<>"'`]+/gi;
const FILE_PATTERN =
  /file:\/\/\/?[^\s<>"'`]+|[A-Za-z]:[\\/][^\s<>"'`]+|\\\\[^\s<>"'`]+|(?:\/|~[\\/]|\.{1,2}[\\/])[^\s<>"'`]+|(?:[A-Za-z0-9_@+~.-]+[\\/])+[^\s<>"'`]+|[A-Za-z0-9_@+~-]+\.[A-Za-z0-9]{1,16}(?::\d+(?::\d+)?)?/g;
const MAX_LINE_LENGTH = 2000;
const MAX_LINK_LENGTH = 1024;
const MAX_RESOLVED_FILE_LINKS = 10;
const MAX_HARD_WRAPPED_URL_ROWS = 8;
const URL_CONTINUATION_PATTERN = /^[A-Za-z0-9/?#[\]@!$&'()*+,;=:%._~-]/;
const URL_WRAP_END_PATTERN = /[-/._~=%&?#]$/;
const KNOWN_FILE_EXTENSIONS = new Set([
  "bat",
  "c",
  "cjs",
  "cmd",
  "cpp",
  "css",
  "csv",
  "diff",
  "doc",
  "docx",
  "env",
  "go",
  "h",
  "hpp",
  "html",
  "java",
  "js",
  "json",
  "jsx",
  "lock",
  "md",
  "mjs",
  "pdf",
  "png",
  "jpg",
  "jpeg",
  "gif",
  "bmp",
  "tif",
  "tiff",
  "webp",
  "ppt",
  "pptx",
  "ps1",
  "py",
  "rtf",
  "rs",
  "scss",
  "sh",
  "sql",
  "svelte",
  "toml",
  "ts",
  "tsx",
  "txt",
  "vue",
  "xml",
  "yaml",
  "yml",
  "xls",
  "xlsx",
  "zip",
  "7z",
  "rar",
]);

function defaultOpenFile(path: string, editor: ExternalEditorLaunchSettings) {
  return invoke("open_in_external_editor", { path, editor }) as Promise<void>;
}

function defaultOpenUrl(url: string) {
  return openUrl(url);
}

function defaultValidateFile(path: string) {
  return invoke<boolean>("terminal_link_target_exists", { path });
}

function urlProtocol(value: string) {
  try {
    return new URL(value).protocol.toLowerCase();
  } catch {
    return null;
  }
}

function isHttpUrl(value: string) {
  const protocol = urlProtocol(value);
  return protocol === "http:" || protocol === "https:";
}

function isFileUrl(value: string) {
  return urlProtocol(value) === "file:";
}

/** Opens a validated HTTP(S) URL in a browser without crossing the Tauri boundary. */
export function openHttpUrlInBrowser(value: string) {
  if (!isHttpUrl(value)) {
    return Promise.reject(new Error("Only HTTP(S) URLs can open in a browser"));
  }

  const url = new URL(value).href;
  const opened = typeof window !== "undefined"
    ? window.open(url, "_blank", "noopener,noreferrer")
    : null;
  if (!opened && typeof window !== "undefined") {
    window.location.assign(url);
  }
  return Promise.resolve();
}

function openBrowserLink(url: string, options: TerminalLinkProviderOptions) {
  const open = options.openUrl ?? defaultOpenUrl;
  open(url).catch((error) => {
    const fallback = typeof window !== "undefined"
      ? window.open(url, "_blank", "noopener,noreferrer")
      : null;
    if (!fallback) {
      options.onOpenError?.(`Failed to open terminal link: ${String(error)}`);
    }
  });
}

function exactLinkForTarget(links: TerminalDetectedLink[], target: string) {
  const normalizedTarget = normalizeFileToken(trimTerminalToken(target));
  return links.find((link) => link.startIndex === 0 && link.text === normalizedTarget) ?? null;
}

function trimTerminalToken(token: string) {
  let trimmed = token;
  while (/[.,;!?]$/.test(trimmed)) {
    trimmed = trimmed.slice(0, -1);
  }
  while (/[\])}]$/.test(trimmed)) {
    const last = trimmed[trimmed.length - 1];
    const opener = last === ")" ? "(" : last === "]" ? "[" : "{";
    if (trimmed.includes(opener)) {
      break;
    }
    trimmed = trimmed.slice(0, -1);
  }
  return trimmed;
}

function stripLocationSuffix(path: string) {
  const visualStudioMatch = path.match(/^(.+?)\(\d+(?:,\s*\d+)?\)$/);
  if (visualStudioMatch) {
    return visualStudioMatch[1];
  }
  const match = path.match(/^(.+?)(?::\d+){1,2}$/);
  return match?.[1] ?? path;
}

function normalizeFileToken(token: string) {
  let normalized = trimTerminalToken(token);
  const compilerSuffix = normalized.match(/^(.+\(\d+(?:,\s*\d+)?\)):/);
  if (compilerSuffix) {
    normalized = compilerSuffix[1];
  }
  return normalized;
}

function pathWithoutFileScheme(path: string) {
  if (!path.toLowerCase().startsWith("file://")) {
    return path;
  }
  try {
    const uri = new URL(path);
    const decodedPath = decodeURIComponent(uri.pathname);
    const host = uri.hostname;
    if (host && host.toLowerCase() !== "localhost") {
      return `\\\\${host}${decodedPath.replace(/\//g, "\\")}`;
    }
    return decodedPath.startsWith("/") && /^[A-Za-z]:/.test(decodedPath.slice(1))
      ? decodedPath.slice(1)
      : decodedPath;
  } catch {
    const withoutScheme = path.replace(/^file:\/\//i, "");
    const normalized = withoutScheme.startsWith("/") && /^[A-Za-z]:/.test(withoutScheme.slice(1))
      ? withoutScheme.slice(1)
      : withoutScheme;
    try {
      return decodeURIComponent(normalized);
    } catch {
      return normalized;
    }
  }
}

function isAbsolutePath(path: string) {
  return /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\") || path.startsWith("/") || path.startsWith("~");
}

function normalizePathSegments(path: string, separator: "\\" | "/") {
  const isWindows = separator === "\\";
  // Keep the leading pair until the UNC server/share root is recognized.
  const normalized = path.replace(/[\\/]/g, separator);
  const prefixMatch = isWindows
    ? normalized.match(/^([A-Za-z]:|\\\\[^\\]+\\[^\\]+)(?:\\|$)/)
    : normalized.match(/^(\/)/);
  const prefix = prefixMatch?.[1] ?? "";
  const remainder = prefix ? normalized.slice(prefix.length) : normalized;
  const rest = prefix && remainder.startsWith(separator) ? remainder.slice(1) : remainder;
  const out: string[] = [];

  for (const part of rest.split(separator)) {
    if (!part || part === ".") {
      continue;
    }
    if (part === "..") {
      if (out.length > 0) {
        out.pop();
      }
      continue;
    }
    out.push(part);
  }

  if (!prefix) {
    return out.join(separator);
  }
  if (prefix === "/") {
    return `${prefix}${out.join(separator)}`;
  }
  return out.length > 0 ? `${prefix}${separator}${out.join(separator)}` : prefix;
}

function resolveFileTarget(path: string, basePath?: string | null) {
  const target = stripLocationSuffix(pathWithoutFileScheme(normalizeFileToken(path)));
  if (!basePath || isAbsolutePath(target)) {
    return target;
  }

  const separator = /^[A-Za-z]:/.test(basePath) || basePath.includes("\\") ? "\\" : "/";
  const normalizedBase = basePath.replace(/[\\/]+$/, "");
  return normalizePathSegments(`${normalizedBase}${separator}${target}`, separator);
}

function fileExtension(path: string) {
  const withoutLocation = stripLocationSuffix(path);
  const fileName = withoutLocation.split(/[\\/]/).pop() ?? withoutLocation;
  const extension = fileName.includes(".") ? fileName.split(".").pop()?.toLowerCase() : null;
  return extension ?? null;
}

function isLikelyFilePath(path: string) {
  const token = normalizeFileToken(path);
  if (token.toLowerCase().startsWith("file://")) {
    return true;
  }
  const normalized = stripLocationSuffix(pathWithoutFileScheme(token));
  if (normalized.toLowerCase().startsWith("http://") || normalized.toLowerCase().startsWith("https://")) {
    return false;
  }
  const extension = fileExtension(normalized);
  return extension !== null && KNOWN_FILE_EXTENSIONS.has(extension);
}

function hasStrongPathSignal(path: string) {
  return isLikelyFilePath(path);
}

function overlapsExistingLink(startIndex: number, length: number, links: TerminalDetectedLink[]) {
  const endIndex = startIndex + length;
  return links.some((link) => {
    const linkEnd = link.startIndex + link.text.length;
    return startIndex < linkEnd && endIndex > link.startIndex;
  });
}

function lineText(line: IBufferLine, trimRight: boolean) {
  return line.translateToString(trimRight);
}

function hardWrappedLineText(line: IBufferLine) {
  return line.translateToString(true);
}

function leadingWhitespaceLength(text: string) {
  return text.length - text.trimStart().length;
}

function startsWithUrlContinuation(text: string) {
  const leading = leadingWhitespaceLength(text);
  if (leading === 0) {
    return false;
  }
  const trimmed = text.slice(leading);
  return URL_CONTINUATION_PATTERN.test(trimmed);
}

function trailingWrappableUrl(text: string) {
  for (const match of text.matchAll(URL_PATTERN)) {
    const url = trimTerminalToken(match[0]);
    const startIndex = match.index ?? 0;
    if (startIndex + url.length === text.length && URL_WRAP_END_PATTERN.test(url)) {
      return url;
    }
  }
  return null;
}

function hardWrappedTextBetween(activeBuffer: Terminal["buffer"]["active"], startIndex: number, endIndex: number) {
  const parts: string[] = [];
  for (let index = startIndex; index <= endIndex; index++) {
    const line = activeBuffer.getLine(index);
    if (!line) {
      break;
    }
    const text = hardWrappedLineText(line);
    parts.push(index === startIndex ? text : text.slice(leadingWhitespaceLength(text)));
  }
  return parts.join("");
}

function appendMappedText(target: WrappedTerminalLine, bufferLineNumber: number, text: string, startColumn: number) {
  target.text += text;
  for (let index = 0; index < text.length; index++) {
    target.cells.push({
      x: startColumn + index + 1,
      y: bufferLineNumber,
    });
  }
}

function readWrappedTerminalLine(term: Terminal, bufferLineNumber: number): WrappedTerminalLine | null {
  const activeBuffer = term.buffer.active;
  const requestedIndex = bufferLineNumber - 1;
  const requestedLine = activeBuffer.getLine(requestedIndex);
  if (!requestedLine) {
    return null;
  }

  let startIndex = requestedIndex;
  while (startIndex > 0 && activeBuffer.getLine(startIndex)?.isWrapped) {
    startIndex--;
  }

  let endIndex = requestedIndex;
  while (activeBuffer.getLine(endIndex + 1)?.isWrapped) {
    endIndex++;
  }

  let logicalStartIndex = startIndex;
  let logicalEndIndex = endIndex;
  while (
    logicalStartIndex > 0 &&
    startIndex - logicalStartIndex < MAX_HARD_WRAPPED_URL_ROWS &&
    startsWithUrlContinuation(hardWrappedLineText(activeBuffer.getLine(logicalStartIndex) as IBufferLine)) &&
    trailingWrappableUrl(hardWrappedTextBetween(activeBuffer, logicalStartIndex - 1, logicalEndIndex))
  ) {
    logicalStartIndex--;
  }

  while (
    activeBuffer.getLine(logicalEndIndex + 1) &&
    logicalEndIndex - endIndex < MAX_HARD_WRAPPED_URL_ROWS &&
    startsWithUrlContinuation(hardWrappedLineText(activeBuffer.getLine(logicalEndIndex + 1) as IBufferLine)) &&
    trailingWrappableUrl(hardWrappedTextBetween(activeBuffer, logicalStartIndex, logicalEndIndex))
  ) {
    logicalEndIndex++;
  }

  const mapped: WrappedTerminalLine = { cells: [], text: "" };
  const hasHardWrappedUrl = logicalStartIndex !== startIndex || logicalEndIndex !== endIndex;
  for (let index = logicalStartIndex; index <= logicalEndIndex; index++) {
    const line = activeBuffer.getLine(index);
    if (!line) {
      break;
    }
    if (hasHardWrappedUrl) {
      const rawText = hardWrappedLineText(line);
      const leading = index === logicalStartIndex ? 0 : leadingWhitespaceLength(rawText);
      appendMappedText(mapped, index + 1, rawText.slice(leading), leading);
    } else {
      appendMappedText(mapped, index + 1, lineText(line, index === logicalEndIndex), 0);
    }
  }

  return mapped;
}

function terminalLinkRange(line: WrappedTerminalLine, link: TerminalDetectedLink): ILink["range"] {
  const start = line.cells[link.startIndex];
  const end = line.cells[link.startIndex + link.text.length - 1] ?? start;

  return {
    start,
    end,
  };
}

export async function getTerminalLinksForBufferLine(
  term: Terminal,
  bufferLineNumber: number,
  options: TerminalLinkProviderOptions,
): Promise<TerminalProviderLinkSnapshot[]> {
  const line = readWrappedTerminalLine(term, bufferLineNumber);
  if (!line?.text) {
    return [];
  }

  const links = await findValidatedTerminalLinks(
    line.text,
    options.getBasePath?.(),
    options.validateFile ?? defaultValidateFile,
  );

  return links.map((link) => ({
    kind: link.kind,
    range: terminalLinkRange(line, link),
    target: link.target,
    text: link.text,
  }));
}

export function findTerminalLinks(line: string, basePath?: string | null): TerminalDetectedLink[] {
  const links: TerminalDetectedLink[] = [];
  if (line.length > MAX_LINE_LENGTH) {
    return links;
  }

  for (const match of line.matchAll(URL_PATTERN)) {
    const rawText = match[0];
    const text = trimTerminalToken(rawText);
    if (text.length > MAX_LINK_LENGTH) {
      continue;
    }
    links.push({
      kind: "url",
      text,
      target: text,
      startIndex: match.index ?? 0,
    });
  }

  for (const match of line.matchAll(FILE_PATTERN)) {
    const rawText = match[0];
    const text = normalizeFileToken(rawText);
    const startIndex = match.index ?? 0;
    if (!text || text.length > MAX_LINK_LENGTH || overlapsExistingLink(startIndex, text.length, links) || !isLikelyFilePath(text)) {
      continue;
    }
    links.push({
      kind: "file",
      text,
      target: resolveFileTarget(text, basePath),
      startIndex,
    });
  }

  return links.sort((a, b) => a.startIndex - b.startIndex);
}

export async function findValidatedTerminalLinks(
  line: string,
  basePath: string | null | undefined,
  validateFile: (path: string) => Promise<boolean>,
): Promise<TerminalDetectedLink[]> {
  const parsedLinks = findTerminalLinks(line, basePath);
  const links: TerminalDetectedLink[] = [];
  let resolvedFileLinks = 0;
  let resolvedFileAttempts = 0;

  for (const link of parsedLinks) {
    if (link.kind === "url") {
      links.push(link);
      continue;
    }
    if (resolvedFileAttempts >= MAX_RESOLVED_FILE_LINKS) {
      return links.sort((a, b) => a.startIndex - b.startIndex);
    }
    resolvedFileAttempts++;
    if (await validateFile(link.target)) {
      links.push(link);
      resolvedFileLinks++;
      if (resolvedFileLinks >= MAX_RESOLVED_FILE_LINKS) {
        return links.sort((a, b) => a.startIndex - b.startIndex);
      }
    }
  }

  if (line.length > MAX_LINE_LENGTH || resolvedFileLinks >= MAX_RESOLVED_FILE_LINKS) {
    return links;
  }

  for (const match of line.matchAll(FILE_PATTERN)) {
    const text = normalizeFileToken(match[0]);
    const startIndex = match.index ?? 0;
    if (
      !text ||
      text.length > MAX_LINK_LENGTH ||
      hasStrongPathSignal(text) ||
      overlapsExistingLink(startIndex, text.length, links)
    ) {
      continue;
    }

    const target = resolveFileTarget(text, basePath);
    if (resolvedFileAttempts >= MAX_RESOLVED_FILE_LINKS) {
      break;
    }
    resolvedFileAttempts++;
    if (await validateFile(target)) {
      links.push({
        kind: "file",
        text,
        target,
        startIndex,
      });
      resolvedFileLinks++;
      if (resolvedFileLinks >= MAX_RESOLVED_FILE_LINKS) {
        break;
      }
    }
  }

  return links.sort((a, b) => a.startIndex - b.startIndex);
}

/** Resolve an explicit file destination without tokenizing it as terminal prose.
 * Markdown destinations may contain spaces that are part of the filename. */
export async function resolveExplicitFileLink(
  path: string,
  options: Pick<TerminalLinkProviderOptions, "getBasePath" | "validateFile">,
): Promise<TerminalDetectedLink | null> {
  if (!path || path.length > MAX_LINK_LENGTH) return null;
  const target = resolveFileTarget(path, options.getBasePath?.());
  const validate = options.validateFile ?? defaultValidateFile;
  return await validate(target) ? { kind: "file", text: path, target, startIndex: 0 } : null;
}

export async function resolveTerminalLinkTarget(
  target: string,
  options: Pick<TerminalLinkProviderOptions, "getBasePath" | "validateFile"> = {},
): Promise<TerminalDetectedLink | null> {
  const basePath = options.getBasePath?.();
  const parsedLink = exactLinkForTarget(findTerminalLinks(target, basePath), target);
  const validateFile = options.validateFile ?? defaultValidateFile;
  if (parsedLink?.kind === "url") return parsedLink;
  if (parsedLink?.kind === "file") {
    return await validateFile(parsedLink.target) ? parsedLink : null;
  }
  const validatedLink = exactLinkForTarget(await findValidatedTerminalLinks(target, basePath, validateFile), target);
  return validatedLink;
}

export function openTerminalDetectedLink(
  link: Pick<TerminalDetectedLink, "kind" | "target" | "text">,
  options: Pick<TerminalLinkProviderOptions, "getExternalEditor" | "onOpenError" | "openFile" | "openUrl">,
) {
  if (link.kind === "url") {
    openBrowserLink(link.target, {
      getExternalEditor: options.getExternalEditor,
      onOpenError: options.onOpenError,
      openFile: options.openFile,
      openUrl: options.openUrl,
    });
    return;
  }
  const editor = options.getExternalEditor?.();
  if (!editor) {
    options.onOpenError?.("Failed to open terminal link: no file opener is configured");
    return;
  }
  (options.openFile ?? defaultOpenFile)(link.target, editor).catch((error) => {
    options.onOpenError?.(`Failed to open terminal link: ${String(error)}`);
  });
}

function activateTerminalHyperlink(target: string, options: TerminalLinkProviderOptions) {
  if (isHttpUrl(target)) {
    openBrowserLink(target, options);
    return;
  }
  if (!isFileUrl(target)) {
    options.onOpenError?.(`Failed to open terminal link: unsupported URL scheme`);
    return;
  }

  void resolveTerminalLinkTarget(target, options)
    .then((link) => {
      if (!link || link.kind !== "file") {
        options.onOpenError?.("Failed to open terminal link: file target was not validated");
        return;
      }
      openTerminalDetectedLink(link, options);
    })
    .catch((error) => {
      options.onOpenError?.(`Failed to resolve terminal link: ${String(error)}`);
    });
}

export function installTerminalLinkProvider(term: Terminal, options: TerminalLinkProviderOptions) {
  if (term.options) {
    term.options.linkHandler = {
      allowNonHttpProtocols: !options.httpOnly,
      activate: (_event, text) => {
        if (options.httpOnly) {
          if (isHttpUrl(text)) openBrowserLink(text, options);
          return;
        }
        activateTerminalHyperlink(text, options);
      },
    };
  }

  // Keep URL detection synchronous. A mixed URL/file provider used to wait on
  // filesystem validation before reporting a link, which makes plain URLs
  // unreliable in provider TUIs and during a busy terminal render.
  const urlProvider = term.registerLinkProvider({
    provideLinks(bufferLineNumber, callback) {
      const line = readWrappedTerminalLine(term, bufferLineNumber);
      const links = line
        ? findTerminalLinks(line.text, options.getBasePath?.())
          .filter((link) => link.kind === "url")
          .map<ILink>((link) => ({
            range: terminalLinkRange(line, link),
            text: link.text,
            decorations: {
              pointerCursor: true,
              underline: true,
            },
            activate: () => {
              openTerminalDetectedLink(link, options);
            },
          }))
        : [];
      callback(links.length > 0 ? links : undefined);
    },
  });

  const fileProvider = options.httpOnly
    ? null
    : term.registerLinkProvider({
        provideLinks(bufferLineNumber, callback) {
          getTerminalLinksForBufferLine(term, bufferLineNumber, options)
            .then((links) => links.filter((link) => link.kind === "file"))
            .then((links) => links.map<ILink>((link) => ({
              range: link.range,
              text: link.text,
              decorations: {
                pointerCursor: true,
                underline: true,
              },
              activate: () => {
                openTerminalDetectedLink(link, options);
              },
            })))
            .then((links) => {
              callback(links.length > 0 ? links : undefined);
            })
            .catch((error) => {
              options.onOpenError?.(`Failed to resolve terminal links: ${String(error)}`);
              callback(undefined);
            });
        },
      });

  return {
    dispose() {
      urlProvider.dispose();
      fileProvider?.dispose();
    },
  };
}
