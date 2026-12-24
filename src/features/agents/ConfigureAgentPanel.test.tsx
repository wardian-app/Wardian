import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ConfigureAgentPanel } from "./ConfigureAgentPanel";
import { useLibraryStore } from "../../store/useLibraryStore";
import type { AgentConfig, ProviderReadiness, UserFacingProviderName } from "../../types";

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
}));

const invokeMock = vi.mocked(invoke);
const writeTextMock = vi.mocked(writeText);

const readiness = (
  provider: UserFacingProviderName,
  available: boolean,
): ProviderReadiness => ({
  provider,
  display_name: provider === "opencode" ? "OpenCode" : `${provider[0].toUpperCase()}${provider.slice(1)}`,
  available,
  executable: available ? provider : null,
  reason: available ? null : `The ${provider} command was not found.`,
});

const allProvidersReady: ProviderReadiness[] = [
  readiness("claude", true),
  readiness("codex", true),
  readiness("gemini", true),
  readiness("antigravity", true),
  readiness("opencode", true),
];

const baseAgent: AgentConfig = {
  session_id: "agent-1",
  session_name: "Alpha",
  agent_class: "Coder",
  folder: "D:/Development/Wardian",
  is_off: true,
  provider: "codex",
  codex_sandbox_mode: "workspace-write",
};

const classes = [{ name: "Coder", description: "", is_default: true }];

const mockConfigureInvokes = (providerReadiness = allProvidersReady) => {
  invokeMock.mockImplementation(async (command) => {
    if (command === "list_provider_readiness") return providerReadiness;
    if (command === "update_agent_config") return null;
    if (command === "resolve_system_include_directories") return [];
    return null;
  });
};

describe("ConfigureAgentPanel", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    writeTextMock.mockReset();
    vi.spyOn(window, "alert").mockReset().mockImplementation(() => {});
    mockConfigureInvokes();
  });

  it("keeps Off selection passive and discovers models only for an explicit configuration change", async () => {
    const defaultInvoke = invokeMock.getMockImplementation();
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "list_provider_model_catalog") return {
        provider: "codex", refresh_error: null,
        models: [{ id: "model-target", display_name: "Target model", effort_options: [], is_default: false }],
      };
      return defaultInvoke?.(command, args);
    });
    render(<ConfigureAgentPanel agentId="agent-1" agents={[baseAgent]} agentClasses={classes} telemetry={{}} onSaved={() => {}} />);
    const picker = await screen.findByRole("button", { name: "Choose model" });
    expect(invokeMock).not.toHaveBeenCalledWith("list_provider_model_catalog", expect.anything());
    const user = userEvent.setup();
    await user.click(picker);
    await screen.findByRole("option", { name: "Target model" });
    await user.selectOptions(screen.getByLabelText("Model"), "model-target");
    await user.click(screen.getByRole("button", { name: "Save Changes" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("update_agent_config", {
      newConfig: expect.objectContaining({ model: "model-target", is_off: true }),
    }));
    expect(invokeMock).not.toHaveBeenCalledWith("resume_agent", expect.anything());
  });

  it("keeps draft edits and saves the latest session identity across automatic model updates", async () => {
    const user = userEvent.setup();
    const defaultInvoke = invokeMock.getMockImplementation();
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "list_provider_model_catalog") return {
        provider: "codex", refresh_error: null,
        models: [{ id: "draft", display_name: "Draft model", effort_options: [], is_default: false }],
      };
      return defaultInvoke?.(command, args);
    });
    const agent = { ...baseAgent, is_off: false, model: "saved", resume_session: "old" };
    const props = { agentId: agent.session_id, agentClasses: classes, onSaved: vi.fn() };
    const { rerender } = render(<ConfigureAgentPanel {...props} agents={[agent]} telemetry={{}} />);
    await screen.findByRole("option", { name: "Draft model" });
    expect(screen.getByLabelText("Model")).toHaveValue("saved");
    expect(screen.getByText("Model not reported")).toBeVisible();
    await user.selectOptions(screen.getByLabelText("Model"), "draft");
    await user.type(screen.getByLabelText(/Description/), "Unsaved");
    const current = { ...agent, resume_session: "new" };
    const metrics = {
      session_id: agent.session_id, current_status: "Idle", cpu_usage: 0, memory_mb: 0, uptime_seconds: 0,
      query_count: 0, init_timestamp: null, log_path: null,
      observed_model: { model: "actual", source: "last_turn" as const, provider: "codex", provider_session_id: "new", generation: 2 },
    };
    rerender(<ConfigureAgentPanel {...props} agents={[current]} telemetry={{ [agent.session_id]: metrics }} />);
    expect(screen.getByLabelText("Model")).toHaveValue("draft");
    expect(screen.getByLabelText(/Description/)).toHaveValue("Unsaved");
    const modelReadout = screen.getByText("actual", { exact: true });
    expect(modelReadout).toBeVisible();
    expect(modelReadout).toHaveAccessibleDescription("Reported on the last turn. Saved model: saved.");
    expect(screen.getByText("Reported on the last turn. Saved model: saved.")).not.toBeVisible();
    await user.click(modelReadout);
    expect(screen.getByText("Reported on the last turn. Saved model: saved.")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Save Changes" }));
    expect(invokeMock).toHaveBeenCalledWith("update_agent_config", {
      newConfig: expect.objectContaining({ model: "draft", description: "Unsaved", resume_session: "new" }),
    });
    expect(current.model).toBe("saved");
  });

  it("normalizes legacy flat provider fields before saving", async () => {
    const user = userEvent.setup();

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[baseAgent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={() => {}}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Advanced Settings" }));
    expect(screen.getByLabelText("Sandbox Mode")).toHaveValue("workspace-write");

    await user.click(screen.getByRole("button", { name: "Save Changes" }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("update_agent_config", {
        newConfig: expect.objectContaining({
          provider: "codex",
          provider_config: expect.objectContaining({
            type: "codex",
            sandbox_mode: "workspace-write",
          }),
        }),
      });
    });
  });

  it("saves an optional description without asking for a provider restart", async () => {
    const user = userEvent.setup();

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[baseAgent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={() => {}}
      />,
    );

    const description = screen.getByLabelText(/Description/);
    expect(description).toHaveAttribute("maxlength", "280");
    expect(screen.queryByText(/A memo shown in agent lists/i)).not.toBeInTheDocument();
    await user.type(description, "Owns frontend release follow-up");
    await user.click(screen.getByRole("button", { name: "Save Changes" }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("update_agent_config", {
        newConfig: expect.objectContaining({
          description: "Owns frontend release follow-up",
        }),
      });
    });
    expect(window.alert).not.toHaveBeenCalled();
  });

  it("reports saved settings separately when live application is deferred", async () => {
    const onSaved = vi.fn();
    invokeMock.mockImplementation(async (command) => {
      if (command === "list_provider_readiness") return allProvidersReady;
      if (command === "resolve_system_include_directories") return [];
      if (command === "update_agent_config") {
        return {
          config: {
            ...baseAgent,
            model: "gpt-target",
            provider_config: { type: "codex", reasoning_effort: "low" },
          },
          live_application: "deferred",
          live_error: null,
          model: {
            intent: "set",
            desired_value: "gpt-target",
            live_status: "deferred",
            reason: "agent_off",
          },
          reasoning_effort: {
            intent: "set",
            desired_value: "low",
            live_status: "deferred",
            reason: "agent_off",
          },
          restart_required: false,
        };
      }
      return null;
    });
    const user = userEvent.setup();

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[baseAgent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={onSaved}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Save Changes" }));

    await waitFor(() => expect(onSaved).toHaveBeenCalledTimes(1));
    expect(window.alert).toHaveBeenCalledWith(
      "Configuration saved. Live settings deferred (agent_off). Saved model: gpt-target; saved reasoning effort: low.",
    );
  });

  it("shows and copies the Wardian agent ID instead of the provider resume ID", async () => {
    const user = userEvent.setup();
    const agent = {
      ...baseAgent,
      resume_session: "provider-thread-1",
    };

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[agent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={() => {}}
      />,
    );

    expect(screen.getByText("Agent ID")).toBeInTheDocument();
    expect(screen.getByDisplayValue("agent-1")).toBeInTheDocument();
    expect(screen.queryByDisplayValue("provider-thread-1")).not.toBeInTheDocument();

    await user.click(screen.getAllByRole("button", { name: "Copy" })[0]);

    expect(writeTextMock).toHaveBeenCalledWith("agent-1");
  });

  it("labels unavailable providers and blocks saving stale unavailable provider state", async () => {
    const user = userEvent.setup();
    mockConfigureInvokes([
      readiness("claude", true),
      readiness("codex", false),
      readiness("gemini", true),
      readiness("opencode", true),
    ]);

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[baseAgent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={() => {}}
      />,
    );

    expect(await screen.findByRole("option", { name: "Codex - not installed" })).toBeDisabled();
    expect(screen.queryByText(/Only provider CLIs found on this machine are selectable/i)).not.toBeInTheDocument();
    const saveButton = screen.getByRole("button", { name: "Save Changes" });
    expect(saveButton).toBeDisabled();

    await user.click(saveButton);

    expect(invokeMock).not.toHaveBeenCalledWith("update_agent_config", expect.anything());
  });

  it("saves after switching an unavailable current provider to an available one", async () => {
    const user = userEvent.setup();
    mockConfigureInvokes([
      readiness("claude", true),
      readiness("codex", false),
      readiness("gemini", true),
      readiness("opencode", true),
    ]);

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[baseAgent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={() => {}}
      />,
    );

    await user.selectOptions(await screen.findByLabelText("Provider"), "claude");
    await user.click(screen.getByRole("button", { name: "Save Changes" }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("update_agent_config", {
        newConfig: expect.objectContaining({
          provider: "claude",
          provider_config: {
            type: "claude",
            permission_mode: "bypassPermissions",
          },
        }),
      });
    });
  });

  it("keeps saving available when provider readiness cannot be checked", async () => {
    invokeMock.mockImplementation(async (command) => {
      if (command === "list_provider_readiness") throw new Error("readiness unavailable");
      if (command === "update_agent_config") return null;
      if (command === "resolve_system_include_directories") return [];
      return null;
    });
    const user = userEvent.setup();

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[baseAgent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={() => {}}
      />,
    );

    expect(await screen.findByText("Unable to check provider readiness.")).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "Codex" })).toBeInTheDocument();
    const saveButton = screen.getByRole("button", { name: "Save Changes" });
    expect(saveButton).toBeEnabled();

    await user.click(saveButton);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("update_agent_config", {
        newConfig: expect.objectContaining({
          provider: "codex",
          provider_config: expect.objectContaining({ type: "codex" }),
        }),
      });
    });
  });

  it("opens the library at the skills section instead of managing skills inline", async () => {
    const user = userEvent.setup();

    render(
      <ConfigureAgentPanel
        agentId="agent-1"
        agents={[baseAgent]}
        agentClasses={classes}
        telemetry={{}}
        onSaved={() => {}}
      />,
    );

    await user.click(screen.getByTestId("configure-agent-manage-skills"));

    expect(useLibraryStore.getState().activeSection).toBe("skills");
  });
});
