import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { openUrl } from "@tauri-apps/plugin-opener";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChatMarkdown } from "./ChatMarkdown";
import { safeMarkdownUrl } from "./markdownSafety";

const markdownWork = vi.hoisted(() => vi.fn());
vi.mock("react-markdown", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-markdown")>();
  return { ...actual, default: (props: Parameters<typeof actual.default>[0]) => {
    markdownWork(props.children);
    return <actual.default {...props} />;
  } };
});

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
}));

describe("safeMarkdownUrl", () => {
  it("allows http, https, and file urls while rejecting unsafe schemes", () => {
    expect(safeMarkdownUrl("https://example.test/docs")).toBe("https://example.test/docs");
    expect(safeMarkdownUrl("http://example.test/docs")).toBe("http://example.test/docs");
    expect(safeMarkdownUrl("file:///tmp/AGENTS.md")).toBe("file:///tmp/AGENTS.md");
    expect(safeMarkdownUrl("javascript:alert(1)")).toBeNull();
    expect(safeMarkdownUrl("data:text/html,hello")).toBeNull();
  });
});

describe("ChatMarkdown", () => {
  it("isolates unchanged parser work while preserving code-copy state and source/link-policy updates", async () => {
    vi.mocked(writeText).mockResolvedValue(undefined);
    const source = "[local](file:///tmp/a.md)\n\n```ts\nconst stable = true;\n```";
    const policy = { allowFileLinks: true };
    const view = render(<ChatMarkdown source={source} linkHandling={policy} />);
    const code = view.container.querySelector("pre");
    fireEvent.click(screen.getByRole("button", { name: "Copy code block" }));
    const copied = await screen.findByRole("button", { name: "Copy code block copied" });
    const calls = markdownWork.mock.calls.length;
    view.rerender(<ChatMarkdown source={source} linkHandling={policy} />);
    expect(markdownWork).toHaveBeenCalledTimes(calls);
    expect(view.container.querySelector("pre")).toBe(code);
    expect(screen.getByRole("button", { name: "Copy code block copied" })).toBe(copied);
    view.rerender(<ChatMarkdown source={source} linkHandling={{ allowFileLinks: false }} />);
    expect(markdownWork).toHaveBeenCalledTimes(calls + 1);
    expect(screen.queryByRole("link", { name: "local" })).not.toBeInTheDocument();
    const openNext = vi.fn().mockResolvedValue(undefined);
    view.rerender(<ChatMarkdown source={source} linkHandling={{ allowFileLinks: true, openUrl: openNext }} />);
    fireEvent.click(screen.getByRole("link", { name: "local" }));
    await waitFor(() => expect(openNext).toHaveBeenCalledWith("file:///tmp/a.md"));
    view.rerender(<ChatMarkdown source="Updated **source** and [unsafe](javascript:alert)." linkHandling={policy} />);
    expect(screen.getByText("source").tagName).toBe("STRONG");
    expect(screen.queryByRole("link", { name: "unsafe" })).not.toBeInTheDocument();
  });

  it("limits prose blocks without narrowing the technical Markdown lane", () => {
    const view = render(<ChatMarkdown source={"# Heading\n\nParagraph\n\n- List\n\n> Quote\n\n```js\nconst wide = true;\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |"} />);
    expect(view.container.querySelector(".chat-markdown")).not.toHaveClass("chat-prose-block");
    expect(screen.getByText("Paragraph")).toHaveClass("chat-prose-block");
    expect(screen.getByText("Heading")).toHaveClass("chat-prose-block");
    expect(view.container.querySelector("ul")).toHaveClass("chat-prose-block");
    expect(view.container.querySelector("blockquote")).toHaveClass("chat-prose-block");
    expect(screen.getByRole("table").closest(".chat-prose-block")).toBeNull();
    expect(view.container.querySelector("pre")?.closest(".chat-prose-block") ?? null).toBeNull();
  });

  it("renders email summaries as semantic GFM tables", () => {
    render(
      <ChatMarkdown
        source={[
          "| # | Subject | From | Received |",
          "|---|---------|------|----------|",
          "| 1 | RE: Synthetic compliance question for TEST-123 | Alex Reviewer | 2026-06-06 |",
          "| 8 | | Morgan Coordinator | 2026-06-05 |",
        ].join("\n")}
      />,
    );

    const table = screen.getByRole("table");
    expect(within(table).getByRole("columnheader", { name: "#" })).toBeInTheDocument();
    expect(within(table).getByRole("columnheader", { name: "Subject" })).toBeInTheDocument();
    expect(within(table).getByRole("cell", { name: "RE: Synthetic compliance question for TEST-123" })).toBeInTheDocument();
    expect(within(table).getByRole("cell", { name: "Morgan Coordinator" })).toBeInTheDocument();
  });

  it("preserves table alignment, escaped pipes, empty cells, and overflow wrapping", () => {
    const { container } = render(
      <ChatMarkdown
        source={[
          "| Left | Center | Right | Empty |",
          "|:-----|:------:|------:|-------|",
          "| alpha | escaped \\| pipe | VeryLongSyntheticSubjectWithoutSpacesForWrapping | |",
        ].join("\n")}
      />,
    );

    const wrapper = container.querySelector(".overflow-x-auto");
    expect(wrapper).not.toBeNull();

    const table = screen.getByRole("table");
    expect(within(table).getByRole("columnheader", { name: "Center" })).toHaveStyle({ textAlign: "center" });
    expect(within(table).getByRole("columnheader", { name: "Right" })).toHaveStyle({ textAlign: "right" });
    expect(within(table).getByRole("cell", { name: "escaped | pipe" })).toBeInTheDocument();
    expect(within(table).getByRole("cell", { name: "VeryLongSyntheticSubjectWithoutSpacesForWrapping" })).toHaveClass("break-words");
    expect(table.querySelectorAll("tbody td")[3]).toHaveTextContent("");
  });

  it("renders nested lists and task lists", () => {
    render(
      <ChatMarkdown
        source={[
          "1. Inspect renderer",
          "   - Confirm table support",
          "   - Confirm link safety",
          "2. Add tests",
          "   - [x] Existing markdown behavior",
          "   - [ ] GFM table coverage",
        ].join("\n")}
      />,
    );

    expect(screen.getByText("Inspect renderer")).toBeInTheDocument();
    const topList = screen.getByText("Inspect renderer").closest("ol");
    expect(topList).not.toBeNull();
    const topItems = topList ? within(topList).getAllByRole("listitem", { hidden: true }) : [];
    const inspectItem = screen.getByText("Inspect renderer").closest("li") as HTMLElement;
    const testsItem = screen.getByText("Add tests").closest("li") as HTMLElement;
    expect(inspectItem.parentElement).toBe(topList);
    expect(testsItem.parentElement).toBe(topList);
    expect(topItems).toContain(inspectItem);
    expect(topItems).toContain(testsItem);
    expect(within(inspectItem).getByText("Confirm table support")).toBeInTheDocument();
    expect(within(inspectItem).getByText("Confirm link safety")).toBeInTheDocument();
    expect(within(inspectItem).getByRole("list")).toHaveTextContent("Confirm table support");
    const checkboxes = screen.getAllByRole("checkbox");
    expect(checkboxes[0]).toBeChecked();
    expect(checkboxes[0]).toBeDisabled();
    expect(screen.getByRole("checkbox", { name: "Completed task item" })).toBe(checkboxes[0]);
    expect(checkboxes[1]).not.toBeChecked();
    expect(checkboxes[1]).toBeDisabled();
    expect(screen.getByRole("checkbox", { name: "Incomplete task item" })).toBe(checkboxes[1]);
    expect(within(testsItem).getByText("Existing markdown behavior")).toBeInTheDocument();
    expect(within(testsItem).getByText("GFM table coverage")).toBeInTheDocument();
    expect(checkboxes[0].closest("li")?.parentElement).toBe(within(testsItem).getByRole("list"));
    expect(checkboxes[1].closest("li")?.parentElement).toBe(within(testsItem).getByRole("list"));
  });

  it("renders blockquotes, horizontal rules, and inline GFM", () => {
    const { container } = render(<ChatMarkdown source={["> quoted error", "", "---", "", "Use **bold**, *italic*, ~~old~~, and `code`."].join("\n")} />);

    expect(screen.getByText("quoted error")).toBeInTheDocument();
    expect(container.querySelector("hr")).not.toBeNull();
    expect(screen.getByText("bold").tagName).toBe("STRONG");
    expect(screen.getByText("italic").tagName).toBe("EM");
    expect(screen.getByText("old").tagName).toBe("DEL");
    expect(screen.getByText("code").tagName).toBe("CODE");
  });

  it("renders safe links and unsafe links without clickable anchors", () => {
    render(<ChatMarkdown source="Safe [docs](https://example.test/docs), local [file](file:///tmp/a.md), unsafe [run](javascript:alert), and bare https://example.test/bare." />);

    expect(screen.getByRole("link", { name: "docs" })).toHaveAttribute("href", "https://example.test/docs");
    expect(screen.getByRole("link", { name: "file" })).toHaveAttribute("href", "file:///tmp/a.md");
    expect(screen.getByRole("link", { name: "https://example.test/bare" })).toHaveAttribute("href", "https://example.test/bare");
    expect(screen.queryByRole("link", { name: "run" })).not.toBeInTheDocument();
    expect(screen.getByText("run")).toBeInTheDocument();
  });

  it("opens safe links through the native opener instead of webview navigation", async () => {
    const openUrlMock = vi.mocked(openUrl);
    openUrlMock.mockResolvedValue(undefined);
    render(<ChatMarkdown source="Read the [docs](https://example.test/docs)." />);

    const link = screen.getByRole("link", { name: "docs" });
    const click = new MouseEvent("click", { bubbles: true, cancelable: true });
    link.dispatchEvent(click);

    expect(click.defaultPrevented).toBe(true);
    await waitFor(() => expect(openUrlMock).toHaveBeenCalledWith("https://example.test/docs"));
  });

  it("opens markdown file path links through the configured external editor", async () => {
    const openUrlMock = vi.mocked(openUrl);
    openUrlMock.mockClear();
    const openFile = vi.fn(async () => {});
    const validateFile = vi.fn(async (path: string) => path === "C:\\repo\\src\\App.tsx");
    render(
      <ChatMarkdown
        linkHandling={{
          getBasePath: () => "C:\\repo",
          getExternalEditor: () => ({
            external_editor: "vscode",
            external_editor_custom_executable: null,
          }),
          openFile,
          validateFile,
        }}
        source="Inspect [the component](src/App.tsx:12)."
      />,
    );

    fireEvent.click(screen.getByRole("link", { name: "the component" }));

    await waitFor(() =>
      expect(openFile).toHaveBeenCalledWith("C:\\repo\\src\\App.tsx", {
        external_editor: "vscode",
        external_editor_custom_executable: null,
      }),
    );
    expect(openUrlMock).not.toHaveBeenCalled();
  });

  it("opens bare markdown file path links with line suffixes through the configured external editor", async () => {
    const openUrlMock = vi.mocked(openUrl);
    openUrlMock.mockClear();
    const openFile = vi.fn(async () => {});
    const validateFile = vi.fn(async (path: string) => path === "C:\\repo\\README.md");
    render(
      <ChatMarkdown
        linkHandling={{
          getBasePath: () => "C:\\repo",
          getExternalEditor: () => ({
            external_editor: "vscode",
            external_editor_custom_executable: null,
          }),
          openFile,
          validateFile,
        }}
        source="Inspect [the readme](README.md:12)."
      />,
    );

    fireEvent.click(screen.getByRole("link", { name: "the readme" }));

    await waitFor(() =>
      expect(openFile).toHaveBeenCalledWith("C:\\repo\\README.md", {
        external_editor: "vscode",
        external_editor_custom_executable: null,
      }),
    );
    expect(openUrlMock).not.toHaveBeenCalled();
  });

  it("validates exact local HTML destinations and never falls back to a URL on failure", async () => {
    const openFile = vi.fn(async () => {});
    const openUrl = vi.fn(async () => {});
    const onOpenError = vi.fn();
    const validateFile = vi.fn(async (path: string) => {
      if (path.endsWith("denied.htm")) throw new Error("denied");
      return path === "/workspace/Design notes/Example.HTm";
    });
    render(<ChatMarkdown linkHandling={{ getBasePath: () => "/workspace",
      getExternalEditor: () => ({ external_editor: "vscode", external_editor_custom_executable: null }),
      validateFile, openFile, openUrl, onOpenError }}
      source={"[local](Design%20notes/Example.HTm) [missing](file:///tmp/missing.html) [denied](denied.htm) "
        + "[bad](javascript:alert.html) [data](data:text/html,test.html) [web](https://example.test/index.html)"} />);
    for (const name of ["local", "missing", "denied", "web"]) {
      fireEvent.click(screen.getByRole("link", { name }));
    }
    await waitFor(() => expect(onOpenError).toHaveBeenCalledTimes(2));
    expect(openFile).toHaveBeenCalledExactlyOnceWith("/workspace/Design notes/Example.HTm", expect.anything());
    expect(openUrl).toHaveBeenCalledExactlyOnceWith("https://example.test/index.html");
    expect(screen.getAllByRole("link")).toHaveLength(4);
  });

  it("renders image markdown as a safe placeholder instead of an img element", () => {
    const { container } = render(<ChatMarkdown source="![diagram](https://example.test/diagram.png)" />);

    expect(container.querySelector("img")).toBeNull();
    expect(screen.getByText("diagram")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "https://example.test/diagram.png" })).toHaveAttribute("href", "https://example.test/diagram.png");
  });

  it("keeps remote file images inert", () => {
    const openUrlMock = vi.fn().mockRejectedValue(new Error("browser-only opener rejected file URL"));
    const openWindow = vi.spyOn(window, "open").mockReturnValue({} as Window);

    render(
      <ChatMarkdown
        linkHandling={{ allowFileLinks: false, openUrl: openUrlMock }}
        source="![host image](file:///tmp/image.png) [page](Demo%20page.HTM) [outside](file:///tmp/report.html)"
      />,
    );

    expect(screen.getByText("host image")).toBeInTheDocument();
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
    expect(openUrlMock).not.toHaveBeenCalled();
    expect(openWindow).not.toHaveBeenCalled();

    openWindow.mockRestore();
  });

  it.each([
    { href: "file:///C:/host/document.md", browserFallback: false },
    { href: "src/App.tsx:12", browserFallback: false },
    { href: "http://example.test/docs", browserFallback: true },
    { href: "https://example.test/docs", browserFallback: true },
  ])("handles rejected remote opener activation for $href", async ({ href, browserFallback }) => {
    let rejectOpen!: (error: Error) => void;
    const pendingOpen = new Promise<void>((_resolve, reject) => {
      rejectOpen = reject;
    });
    const openUrlMock = vi.fn(() => pendingOpen);
    const openWindow = vi.spyOn(window, "open").mockReturnValue(null);

    try {
      render(
        <ChatMarkdown
          linkHandling={{ allowFileLinks: false, openUrl: openUrlMock }}
          source="Read the [docs](https://example.test/docs)."
        />,
      );

      const link = screen.getByRole("link", { name: "docs" });
      // Remote rendering keeps file targets inert. Mutate an allowed anchor to
      // exercise the activation-time rejection guard without changing that policy.
      link.setAttribute("href", href);
      const click = new MouseEvent("click", { bubbles: true, cancelable: true });
      fireEvent(link, click);

      expect(click.defaultPrevented).toBe(true);
      expect(openUrlMock).toHaveBeenCalledExactlyOnceWith(href);
      expect(openWindow).not.toHaveBeenCalled();

      // Flush the rejection handler before asserting absence of a fallback.
      await act(async () => {
        rejectOpen(new Error("remote opener unavailable"));
      });

      if (browserFallback) {
        expect(openWindow).toHaveBeenCalledExactlyOnceWith(href, "_blank", "noopener,noreferrer");
      } else {
        expect(openWindow).not.toHaveBeenCalled();
      }
    } finally {
      openWindow.mockRestore();
    }
  });

  it("keeps code block copy and highlighting behavior", async () => {
    const writeTextMock = vi.mocked(writeText);
    writeTextMock.mockResolvedValue(undefined);

    const { container } = render(<ChatMarkdown source={"```ts\nconst ready = true;\n```"} />);

    expect(screen.getByText("const ready = true;")).toBeInTheDocument();
    expect(container.querySelector('code[data-language="ts"]')).not.toBeNull();
    screen.getByRole("button", { name: "Copy code block" }).click();
    expect(writeTextMock).toHaveBeenCalledWith("const ready = true;");
  });

  it("falls back to the browser clipboard when native copy is unavailable", async () => {
    const writeTextMock = vi.mocked(writeText);
    const browserWriteTextMock = vi.fn().mockResolvedValue(undefined);
    writeTextMock.mockRejectedValueOnce(new Error("native clipboard unavailable"));
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: browserWriteTextMock },
    });

    render(<ChatMarkdown source={"```sh\nnpm run test\n```"} />);

    screen.getByRole("button", { name: "Copy code block" }).click();

    await waitFor(() => expect(browserWriteTextMock).toHaveBeenCalledWith("npm run test"));
  });
});
