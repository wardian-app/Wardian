import { describe, it, expect, vi, beforeEach } from 'vitest';
import { act, render, screen, fireEvent, within, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { invoke } from '@tauri-apps/api/core';
import { buildAgentGraph } from '../../features/graph/graphProjection';
import AgentWatchlist from './AgentWatchlist';
import {
  resetAgentTelemetryStore,
  useAgentTelemetryStore,
  type AgentTelemetryState,
} from '../../features/agents/useAgentTelemetryStore';
import type { AgentConfig, AgentTelemetry } from '../../types';
import type { Watchlist, WatchlistPrefs, AgentInteractions } from './types';

// Mock matchMedia
Object.defineProperty(window, 'matchMedia', {
  writable: true,
  value: vi.fn().mockImplementation(query => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: vi.fn(),
    removeListener: vi.fn(),
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })),
});

describe('AgentWatchlist', () => {
  const invokeMock = vi.mocked(invoke);
  const mockOnSelectionChange = vi.fn();
  const mockOnSelectAgent = vi.fn();
  const mockOnOpenAgent = vi.fn();
  const mockOnOpenAgentToSide = vi.fn();
  const mockOnRevealAgent = vi.fn();
  const mockOnAgentClick = vi.fn();
  const mockOnRename = vi.fn(async () => {});
  const mockOnReorderAgents = vi.fn();
  const mockOnQuery = vi.fn();
  const mockOnPause = vi.fn();
  const mockOnRestart = vi.fn();
  const mockOnClear = vi.fn();
  const mockOnDelete = vi.fn();
  const mockOnDeleteAgents = vi.fn();
  const mockOnClone = vi.fn();
  const mockOnAddAgentsToList = vi.fn();
  const mockOnRemoveAgentsFromList = vi.fn();
  const mockOnCreateTeam = vi.fn();
  const mockOnUngroupTeam = vi.fn();
  const mockOnAddAgentToTeam = vi.fn();
  const mockOnRemoveAgentFromTeam = vi.fn();
  const mockOnRemoveAgentFromTeamAtEntry = vi.fn();
  const mockOnRenameTeam = vi.fn(async () => {});
  const mockOnReorderTeamMember = vi.fn();
  const mockOnActiveListChange = vi.fn();
  const mockOnWatchlistsChange = vi.fn(async () => {});

  const sampleAgents: AgentConfig[] = [
    { session_id: 'agent-1', session_name: 'Alpha', agent_class: 'Coder', folder: 'C:/test', is_off: false },
    { session_id: 'agent-2', session_name: 'Beta', agent_class: 'Architect', folder: 'C:/test', is_off: true },
  ];

  const sampleTelemetry: Record<string, AgentTelemetry> = {
    'agent-1': { session_id: 'agent-1', current_status: 'idle', cpu_usage: 0, memory_mb: 0, uptime_seconds: 0, query_count: 0, init_timestamp: null, log_path: null },
    'agent-2': { session_id: 'agent-2', current_status: 'offline', cpu_usage: 0, memory_mb: 0, uptime_seconds: 0, query_count: 0, init_timestamp: null, log_path: null },
  };

  const sampleWatchlists: Watchlist[] = [
    { id: 'all', name: 'All Agents', agentIds: ['agent-1', 'agent-2'] },
  ];

  /** Telemetry, titles and thoughts come from the store, not from props. */
  function seedProjections(state: Partial<AgentTelemetryState>) {
    useAgentTelemetryStore.setState(state);
  }

  beforeEach(() => {
    resetAgentTelemetryStore();
    seedProjections({ telemetry: sampleTelemetry });
  });

  const defaultProps = {
    agents: sampleAgents,
    selectedAgentIds: new Set<string>(),
    offAgentIds: new Set(['agent-2']),
    onSelectionChange: mockOnSelectionChange,
    onOpenAgent: mockOnOpenAgent,
    onOpenAgentToSide: mockOnOpenAgentToSide,
    onRevealAgent: mockOnRevealAgent,
    onAgentClick: mockOnAgentClick,
    onRename: mockOnRename,
    onReorderAgents: mockOnReorderAgents,
    onQuery: mockOnQuery,
    onPause: mockOnPause,
    onRestart: mockOnRestart,
    onClear: mockOnClear,
    onDelete: mockOnDelete,
    onDeleteAgents: mockOnDeleteAgents,
    onClone: mockOnClone,
    onCreateTeam: mockOnCreateTeam,
    onUngroupTeam: mockOnUngroupTeam,
    onAddAgentToTeam: mockOnAddAgentToTeam,
    onRemoveAgentFromTeam: mockOnRemoveAgentFromTeam,
    onRenameTeam: mockOnRenameTeam,
    onReorderTeamMember: mockOnReorderTeamMember,
    onAddToList: vi.fn(),
    onRemoveFromList: vi.fn(),
    onAddAgentsToList: mockOnAddAgentsToList,
    onRemoveAgentsFromList: mockOnRemoveAgentsFromList,
    onRemoveAgentFromTeamAtEntry: mockOnRemoveAgentFromTeamAtEntry,
    collapsed: false,
    watchlists: sampleWatchlists,
    activeListId: 'all',
    onActiveListChange: mockOnActiveListChange,
    onWatchlistsChange: mockOnWatchlistsChange,
  };

  const defaultPrefs: WatchlistPrefs = {
    columns: [
      { id: 'uptime', visible: false },
      { id: 'provider_model', visible: false },
      { id: 'last_queried', visible: true },
    ],
    sort: null,
    preserve_team_grouping_when_sorted: false,
    collapsed_team_ids: [],
  };
  const defaultInteractions: AgentInteractions = {};
  const mockOnPrefsChange = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();
    invokeMock.mockReset();
  });

  const setRect = (element: Element, top: number, height: number) => {
    Object.defineProperty(element, 'getBoundingClientRect', {
      configurable: true,
      value: () => ({
        top,
        bottom: top + height,
        left: 0,
        right: 240,
        width: 240,
        height,
        x: 0,
        y: top,
        toJSON: () => {},
      }),
    });
  };

  it('renders agent rows correctly', () => {
    render(<AgentWatchlist {...defaultProps} />);
    expect(screen.getByText('Alpha')).toBeInTheDocument();
    expect(screen.getByText('Beta')).toBeInTheDocument();
  });

  it('labels the global roster All Agents', () => {
    render(<AgentWatchlist {...defaultProps} />);

    expect(screen.getByRole('heading', { name: 'All Agents' })).toBeInTheDocument();
  });

  it('keeps the Status column canonical and exposes transient work as activity', () => {
    seedProjections({
      telemetry: {
          ...sampleTelemetry,
          'agent-1': { ...sampleTelemetry['agent-1'], current_status: 'processing' },
      },
      current_thoughts: { 'agent-1': 'Running command npm test' },
    });
    render(
      <AgentWatchlist
        {...defaultProps}
        prefs={{
          ...defaultPrefs,
          columns: [{ id: 'status_label', visible: true }, ...defaultPrefs.columns],
        }}
      />,
    );

    expect(screen.getByText('Processing')).toBeInTheDocument();
    expect(screen.getByLabelText('Status: Processing. Activity: Running command npm test')).toHaveAttribute(
      'title',
      'Activity: Running command npm test',
    );
  });

  it('keeps the roster status and Graph node in step through spawn and title/thought updates', () => {
    const alpha = sampleAgents[0];
    const gamma: AgentConfig = {
      session_id: 'agent-3', session_name: 'Gamma', agent_class: 'Coder', folder: 'C:/test', is_off: false,
    };
    const offAgentIds = new Set<string>();
    const statusPrefs: WatchlistPrefs = {
      ...defaultPrefs,
      columns: [{ id: 'status_label', visible: true }],
    };
    seedProjections({
      telemetry: { 'agent-1': { ...sampleTelemetry['agent-1'], current_status: 'Idle' } },
      terminal_titles: { 'agent-1': '✋ Action Required' },
      current_thoughts: {},
    });

    const graphNode = (agentId: string, agents: AgentConfig[]) => {
      const { telemetry, terminal_titles, current_thoughts } = useAgentTelemetryStore.getState();
      return buildAgentGraph({
        agents,
        telemetry,
        terminalTitles: terminal_titles,
        currentThoughts: current_thoughts,
        teams: [],
        activeList: null,
        interactions: {},
        selectedAgentIds: new Set(),
        enabledReasons: new Set(),
        offAgentIds,
      }).nodes.find((node) => node.id === agentId);
    };

    const watchlistProps = { ...defaultProps, agents: [alpha], offAgentIds, prefs: statusPrefs };
    const { rerender } = render(<AgentWatchlist {...watchlistProps} />);
    const alphaRow = screen.getByLabelText('Agent Alpha');
    expect(useAgentTelemetryStore.getState().telemetry['agent-1'].current_status).toBe('Idle');
    expect(within(alphaRow).getByLabelText('Status: Action Required')).toHaveClass('text-wardian-warning');
    expect(alphaRow.querySelector('.bg-wardian-warning')).toBeInTheDocument();
    expect(graphNode('agent-1', [alpha])).toMatchObject({
      status: 'Action Needed', color: 'var(--color-wardian-warning)',
    });

    const spawnedAgents = [alpha, gamma];
    rerender(<AgentWatchlist {...watchlistProps} agents={spawnedAgents} />);
    const newRow = screen.getByLabelText('Agent Gamma');
    expect(within(newRow).getByText('Idle')).toBeInTheDocument();
    expect(newRow.querySelector('.bg-wardian-success')).toBeInTheDocument();
    expect(graphNode('agent-3', spawnedAgents)).toMatchObject({
      status: 'Idle', color: 'var(--color-wardian-success)',
    });
    expect(useAgentTelemetryStore.getState().telemetry['agent-3']).toBeUndefined();

    act(() => seedProjections({
      terminal_titles: { 'agent-1': '✋ Action Required', 'agent-3': '✋ Action Required' },
    }));
    const actionRow = screen.getByLabelText('Agent Gamma');
    expect(within(actionRow).getByLabelText('Status: Action Required')).toHaveClass('text-wardian-warning');
    expect(actionRow.querySelector('.bg-wardian-warning')).toBeInTheDocument();
    expect(graphNode('agent-3', spawnedAgents)).toMatchObject({
      status: 'Action Needed', color: 'var(--color-wardian-warning)',
    });

    act(() => seedProjections({
      terminal_titles: { 'agent-1': '✋ Action Required', 'agent-3': '' },
      current_thoughts: { 'agent-3': 'Starting provider' },
    }));
    const processingRow = screen.getByLabelText('Agent Gamma');
    expect(within(processingRow).getByLabelText('Status: Processing. Activity: Starting provider'))
      .toHaveClass('text-wardian-processing');
    expect(processingRow.querySelector('.bg-wardian-processing')).toBeInTheDocument();
    expect(graphNode('agent-3', spawnedAgents)).toMatchObject({
      status: 'Processing...', color: 'var(--color-wardian-processing)',
    });
    expect(useAgentTelemetryStore.getState().telemetry['agent-3']).toBeUndefined();
  });

  it('keeps the optional description out of compact roster metadata', () => {
    const describedAgents = [
      { ...sampleAgents[0], description: 'Owns frontend release follow-up' },
      sampleAgents[1],
    ];

    render(<AgentWatchlist {...defaultProps} agents={describedAgents} />);

    const alphaRow = screen.getByText('Alpha').closest('.watchlist-row');
    expect(alphaRow).toHaveTextContent('Coder');
    expect(alphaRow).not.toHaveTextContent('Owns frontend release follow-up');
    expect(screen.queryByText('Coder · Owns frontend release follow-up')).not.toBeInTheDocument();
  });

  it('exposes roster target selection as semantic state', () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        selectedAgentIds={new Set(['agent-1'])}
      />,
    );

    expect(screen.getByLabelText('Agent Alpha')).toHaveAttribute('data-selected', 'true');
    expect(screen.getByLabelText('Agent Beta')).toHaveAttribute('data-selected', 'false');
  });

  it('reveals an agent on a plain click while preserving modified-click selection', () => {
    render(<AgentWatchlist {...defaultProps} onSelectAgent={mockOnSelectAgent} />);
    const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;
    const betaRow = screen.getByText('Beta').closest('.watchlist-row')!;

    fireEvent.click(alphaRow);
    fireEvent.click(betaRow, { ctrlKey: true });
    fireEvent.click(betaRow, { shiftKey: true });

    expect(mockOnSelectAgent).toHaveBeenNthCalledWith(1, 'agent-1', {
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      rangeAgentIds: ['agent-1', 'agent-2'],
    });
    expect(mockOnSelectAgent).toHaveBeenNthCalledWith(2, 'agent-2', {
      ctrlKey: true,
      metaKey: false,
      shiftKey: false,
      rangeAgentIds: ['agent-1', 'agent-2'],
    });
    expect(mockOnSelectAgent).toHaveBeenNthCalledWith(3, 'agent-2', {
      ctrlKey: false,
      metaKey: false,
      shiftKey: true,
      rangeAgentIds: ['agent-1', 'agent-2'],
    });
    expect(mockOnRevealAgent).toHaveBeenCalledTimes(1);
    expect(mockOnRevealAgent).toHaveBeenCalledWith('agent-1');
    expect(mockOnOpenAgent).not.toHaveBeenCalled();
    expect(mockOnOpenAgentToSide).not.toHaveBeenCalled();
    expect(mockOnAgentClick).not.toHaveBeenCalled();
  });

  it('ignores the second click of a double-click after navigating on the first', () => {
    render(<AgentWatchlist {...defaultProps} onSelectAgent={mockOnSelectAgent} />);
    const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;

    fireEvent.click(alphaRow, { detail: 1 });
    fireEvent.click(alphaRow, { detail: 2 });

    expect(mockOnRevealAgent).toHaveBeenCalledTimes(1);
    expect(mockOnRevealAgent).toHaveBeenCalledWith('agent-1');
    expect(mockOnSelectAgent).toHaveBeenCalledTimes(1);
    expect(mockOnOpenAgent).not.toHaveBeenCalled();
    expect(mockOnAgentClick).not.toHaveBeenCalled();
  });

  it('reveals the focused agent with Enter without opening a tab', () => {
    render(<AgentWatchlist {...defaultProps} onSelectAgent={mockOnSelectAgent} />);
    const alphaRow = screen.getByLabelText('Agent Alpha');

    fireEvent.keyDown(alphaRow, { key: 'Enter' });

    expect(mockOnRevealAgent).toHaveBeenCalledWith('agent-1');
    expect(mockOnOpenAgent).not.toHaveBeenCalled();
    expect(mockOnSelectAgent).not.toHaveBeenCalled();
    expect(mockOnSelectionChange).not.toHaveBeenCalled();
  });

  it('opens and closes the inspector with Enter without revealing the row', async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(async (command) => {
      if (command === 'temporary_worker_root_summaries') {
        return {
          summaries: [{
            root_agent_id: 'agent-1',
            active: 1,
            past: 0,
            unknown: 0,
            attention_count: 0,
            attention_waiting: 0,
            attention_failed: 0,
            attention_unknown: 0,
          }],
        };
      }
      if (command === 'temporary_worker_root_details') {
        return {
          root_agent_id: 'agent-1',
          workers: [],
          worker_telemetry: {},
        };
      }
      return undefined;
    });

    render(<AgentWatchlist {...defaultProps} />);
    const badge = await screen.findByTestId('watchlist-child-worker-indicator-agent-1');
    await waitFor(() => {
      expect(invokeMock.mock.calls.filter(([command]) => command === 'temporary_worker_root_summaries').length)
        .toBeGreaterThanOrEqual(2);
    });

    badge.focus();
    await user.keyboard('{Enter}');

    expect(await screen.findByTestId('agent-child-worker-details-agent-1')).toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledWith('temporary_worker_root_details', { rootAgentId: 'agent-1' });
    expect(mockOnRevealAgent).not.toHaveBeenCalled();

    const closeButton = screen.getByRole('button', { name: 'Close subagent details' });
    closeButton.focus();
    await user.keyboard('{Enter}');

    await waitFor(() => {
      expect(screen.queryByTestId('agent-child-worker-details-agent-1')).not.toBeInTheDocument();
    });
    expect(mockOnRevealAgent).not.toHaveBeenCalled();
  });


  it('offers navigation and management actions in one context menu', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;

    fireEvent.contextMenu(alphaRow);
    expect(mockOnOpenAgent).not.toHaveBeenCalled();
    expect(mockOnOpenAgentToSide).not.toHaveBeenCalled();
    expect(screen.getAllByTestId('agent-context-menu')).toHaveLength(1);
    expect(document.querySelectorAll('.context-menu')).toHaveLength(1);
    const menu = screen.getByTestId('agent-context-menu');
    expect(within(menu).getByRole('button', { name: 'Rename' })).toBeInTheDocument();
    fireEvent.click(within(menu).getByRole('button', { name: 'Open' }));

    expect(mockOnOpenAgent).toHaveBeenCalledWith('agent-1');
    expect(mockOnOpenAgentToSide).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByTestId('agent-context-menu')).not.toBeInTheDocument());

    fireEvent.contextMenu(alphaRow);
    expect(screen.getAllByTestId('agent-context-menu')).toHaveLength(1);
    fireEvent.click(within(screen.getByTestId('agent-context-menu')).getByRole('button', { name: 'Open to Side' }));

    expect(mockOnOpenAgentToSide).toHaveBeenCalledWith('agent-1');
    await waitFor(() => expect(screen.queryByTestId('agent-context-menu')).not.toBeInTheDocument());
  });

  it('keeps the legacy onAgentClick callback as a flag-off navigation fallback', () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        onOpenAgent={undefined}
        onOpenAgentToSide={undefined}
        onRevealAgent={undefined}
      />,
    );

    fireEvent.click(screen.getByText('Alpha').closest('.watchlist-row')!);

    expect(mockOnAgentClick).toHaveBeenCalledWith('agent-1');
  });

  it('does not prune persisted individual watchlist entries before agents load', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={[]}
        watchlists={[
          {
            id: 'today',
            name: 'Today',
            entries: [{ type: 'agent', agentId: 'agent-1' }],
          },
        ]}
        activeListId="today"
      />,
    );

    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(mockOnWatchlistsChange).not.toHaveBeenCalled();
  });

  it('filters agents by search term', () => {
    render(<AgentWatchlist {...defaultProps} />);
    const searchInput = screen.getByPlaceholderText('Search agents...');
    
    fireEvent.change(searchInput, { target: { value: 'Alpha' } });
    
    expect(screen.getByText('Alpha')).toBeInTheDocument();
    expect(screen.queryByText('Beta')).not.toBeInTheDocument();
  });

  it('opens context menu on right click', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');
    expect(agentRow).not.toBeNull();

    fireEvent.contextMenu(agentRow!);

    expect(screen.getByText('Rename')).toBeInTheDocument();
    expect(screen.getByText('Pause')).toBeInTheDocument();
    expect(screen.getByText('Restart Session')).toBeInTheDocument();
    expect(within(screen.getByTestId('agent-context-menu')).getByRole('button', { name: 'New Session' })).toBeInTheDocument();
    expect(screen.getByText('Delete')).toBeInTheDocument();
  });

  it('triggers onClear action from the context menu', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);
    fireEvent.click(within(screen.getByTestId('agent-context-menu')).getByRole('button', { name: 'New Session' }));

    expect(mockOnClear).toHaveBeenCalledWith('agent-1');
  });

  it('runs a fresh clone when clicking Clone from a single-agent context menu', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);
    fireEvent.click(within(screen.getByTestId('agent-context-menu')).getByRole('button', { name: 'Clone' }));

    expect(mockOnClone).toHaveBeenCalledWith('agent-1', 'fresh');
  });

  it('offers fresh, profile, and custom clone modes from the clone submenu', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);
    fireEvent.mouseEnter(within(screen.getByTestId('agent-context-menu')).getByRole('button', { name: 'Clone' }));

    expect(screen.getByRole('button', { name: 'Fresh Clone' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Custom Clone' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Profile Clone' }));

    expect(mockOnClone).toHaveBeenCalledWith('agent-1', 'profile');
  });

  it('runs custom clone from the clone submenu', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);
    fireEvent.mouseEnter(within(screen.getByTestId('agent-context-menu')).getByRole('button', { name: 'Clone' }));
    fireEvent.click(screen.getByRole('button', { name: 'Custom Clone' }));

    expect(mockOnClone).toHaveBeenCalledWith('agent-1', 'custom');
  });

  it('uses a bulk context menu when right-clicking inside a multi-selection', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        selectedAgentIds={new Set(['agent-1', 'agent-2'])}
      />
    );
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);

    const menu = screen.getByTestId('agent-context-menu');
    expect(within(menu).getByRole('button', { name: 'Rename' })).toBeDisabled();
    expect(within(menu).getByRole('button', { name: 'New Sessions for Selected' })).toBeInTheDocument();
    expect(within(menu).queryByRole('button', { name: 'Clone' })).not.toBeInTheDocument();

    fireEvent.click(within(menu).getByRole('button', { name: 'New Sessions for Selected' }));

    await waitFor(() => {
      expect(mockOnClear).toHaveBeenCalledWith('agent-1');
      expect(mockOnClear).toHaveBeenCalledWith('agent-2');
    });
  });

  it('applies bulk query, pause, restart, and delete actions to the full selection', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        selectedAgentIds={new Set(['agent-1', 'agent-2'])}
        offAgentIds={new Set()}
      />
    );
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row')!;

    fireEvent.contextMenu(agentRow);
    fireEvent.click(screen.getByRole('button', { name: 'Query Selected' }));
    await waitFor(() => {
      expect(mockOnQuery).toHaveBeenCalledWith('agent-1');
      expect(mockOnQuery).toHaveBeenCalledWith('agent-2');
    });

    fireEvent.contextMenu(agentRow);
    fireEvent.click(screen.getByTestId('context-pause'));
    await waitFor(() => {
      expect(mockOnPause).toHaveBeenCalledWith('agent-1');
      expect(mockOnPause).toHaveBeenCalledWith('agent-2');
    });

    fireEvent.contextMenu(agentRow);
    fireEvent.click(screen.getByTestId('context-start'));
    await waitFor(() => {
      expect(mockOnRestart).toHaveBeenCalledWith('agent-1');
      expect(mockOnRestart).toHaveBeenCalledWith('agent-2');
    });

    fireEvent.contextMenu(agentRow);
    fireEvent.click(screen.getByRole('button', { name: 'Delete Selected' }));
    await waitFor(() => {
      expect(mockOnDeleteAgents).toHaveBeenCalledWith(['agent-1', 'agent-2']);
    });
  });

  it('uses one bulk delete action for a multi-selection', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        selectedAgentIds={new Set(['agent-1', 'agent-2'])}
      />
    );
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row')!;

    fireEvent.contextMenu(agentRow);
    fireEvent.click(screen.getByRole('button', { name: 'Delete Selected' }));

    await waitFor(() => {
      expect(mockOnDeleteAgents).toHaveBeenCalledWith(['agent-1', 'agent-2']);
    });
    expect(mockOnDeleteAgents).toHaveBeenCalledTimes(1);
    expect(mockOnDelete).not.toHaveBeenCalled();
  });

  it('offers team creation for a multi-selection', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        selectedAgentIds={new Set(['agent-1', 'agent-2'])}
      />
    );
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);
    fireEvent.click(screen.getByRole('button', { name: 'Create Team' }));

    expect(mockOnCreateTeam).toHaveBeenCalledWith(['agent-1', 'agent-2']);
  });

  it('offers team creation for a single-agent context menu', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);
    fireEvent.click(screen.getByRole('button', { name: 'Create Team' }));

    expect(mockOnCreateTeam).toHaveBeenCalledWith(['agent-1']);
  });

  it('renders global teams as grouped blocks with team header actions', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    expect(screen.getByText('Core Dev Swarm')).toBeInTheDocument();
    const teamBlock = screen.getByTestId('team-block-team-1');
    expect(within(teamBlock).getByText('Alpha')).toBeInTheDocument();
    expect(within(teamBlock).getByText('Beta')).toBeInTheDocument();

    fireEvent.contextMenu(screen.getByTestId('team-header-team-1'));
    fireEvent.click(screen.getByRole('button', { name: 'Ungroup Team' }));

    expect(mockOnUngroupTeam).toHaveBeenCalledWith('team-1');
  });

  it('applies normal context actions to every team member from the team menu', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.contextMenu(screen.getByTestId('team-header-team-1'));

    const menu = screen.getByTestId('agent-context-menu');
    expect(within(menu).getByRole('button', { name: 'Rename Team' })).toBeInTheDocument();
    expect(within(menu).queryByRole('button', { name: 'Clone' })).not.toBeInTheDocument();
    fireEvent.click(within(menu).getByRole('button', { name: 'Query Team' }));

    await waitFor(() => {
      expect(mockOnQuery).toHaveBeenCalledWith('agent-1');
      expect(mockOnQuery).toHaveBeenCalledWith('agent-2');
    });
  });

  it('renames a team from the team context menu', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.contextMenu(screen.getByTestId('team-header-team-1'));
    fireEvent.click(screen.getByRole('button', { name: 'Rename Team' }));
    const input = screen.getByDisplayValue('Core Dev Swarm');
    fireEvent.change(input, { target: { value: 'Ops Team' } });
    fireEvent.keyDown(input, { key: 'Enter' });

    await waitFor(() => expect(mockOnRenameTeam).toHaveBeenCalledWith('team-1', 'Ops Team'));
  });

  it('includes list actions in the team context menu', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        watchlists={[
          { id: 'all', name: 'All Agents', entries: [{ type: 'team', teamId: 'team-1' }] },
          { id: 'later', name: 'Later', entries: [] },
        ]}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.contextMenu(screen.getByTestId('team-header-team-1'));

    const addButton = screen.getByRole('button', { name: 'Add Team to List' });
    fireEvent.mouseEnter(addButton);
    fireEvent.click(screen.getByRole('button', { name: '1. Later' }));

    expect(mockOnAddAgentsToList).toHaveBeenCalledWith('later', ['agent-1', 'agent-2']);
    expect(defaultProps.onAddToList).not.toHaveBeenCalled();
  });

  it('renders team blocks expanded when no team is collapsed', () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
        prefs={{ ...defaultPrefs, collapsed_team_ids: [] }}
        onPrefsChange={mockOnPrefsChange}
      />
    );

    expect(screen.getByRole('button', { name: 'Collapse Core Dev Swarm' })).toBeInTheDocument();
    expect(within(screen.getByTestId('team-block-team-1')).getByText('Alpha')).toBeInTheDocument();
    expect(within(screen.getByTestId('team-block-team-1')).getByText('Beta')).toBeInTheDocument();
  });

  it('persists a collapsed team from the chevron without selecting the team', () => {
    let controlledPrefs: WatchlistPrefs = { ...defaultPrefs, collapsed_team_ids: [] };
    const handlePrefsChange = vi.fn((next: WatchlistPrefs) => {
      controlledPrefs = next;
    });
    const { rerender } = render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
        prefs={controlledPrefs}
        onPrefsChange={handlePrefsChange}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'Collapse Core Dev Swarm' }));

    expect(mockOnSelectionChange).not.toHaveBeenCalled();
    expect(handlePrefsChange).toHaveBeenCalledWith(expect.objectContaining({
      collapsed_team_ids: ['team-1'],
      collapsed_team_ids_by_list: { all: ['team-1'] },
    }));
    rerender(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
        prefs={controlledPrefs}
        onPrefsChange={handlePrefsChange}
      />
    );
    expect(screen.getByRole('button', { name: 'Expand Core Dev Swarm' })).toBeInTheDocument();
    expect(within(screen.getByTestId('team-block-team-1')).queryByText('Alpha')).not.toBeInTheDocument();
  });

  it('hides team members when a team is collapsed but keeps team actions available', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
        prefs={{ ...defaultPrefs, collapsed_team_ids: ['team-1'] }}
        onPrefsChange={mockOnPrefsChange}
      />
    );

    const teamBlock = screen.getByTestId('team-block-team-1');
    expect(screen.getByRole('button', { name: 'Expand Core Dev Swarm' })).toBeInTheDocument();
    expect(within(teamBlock).queryByText('Alpha')).not.toBeInTheDocument();
    expect(within(teamBlock).queryByText('Beta')).not.toBeInTheDocument();

    fireEvent.contextMenu(screen.getByTestId('team-header-team-1'));
    expect(await screen.findByRole('button', { name: 'Query Team' })).toBeInTheDocument();
  });

  it('persists a collapsed team scoped to the active watchlist', () => {
    const lists: Watchlist[] = [
      { id: 'today', name: 'Today', entries: [{ type: 'team', teamId: 'team-1' }] },
      { id: 'later', name: 'Later', entries: [{ type: 'team', teamId: 'team-1' }] },
    ];
    let controlledPrefs: WatchlistPrefs = { ...defaultPrefs, collapsed_team_ids: [] };
    const handlePrefsChange = vi.fn((next: WatchlistPrefs) => {
      controlledPrefs = next;
    });
    const { rerender } = render(
      <AgentWatchlist
        {...defaultProps}
        watchlists={lists}
        activeListId="today"
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
        prefs={controlledPrefs}
        onPrefsChange={handlePrefsChange}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'Collapse Core Dev Swarm' }));
    expect(handlePrefsChange).toHaveBeenLastCalledWith(expect.objectContaining({
      collapsed_team_ids_by_list: { today: ['team-1'] },
    }));
    rerender(
      <AgentWatchlist
        {...defaultProps}
        watchlists={lists}
        activeListId="today"
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
        prefs={controlledPrefs}
        onPrefsChange={handlePrefsChange}
      />
    );
    expect(within(screen.getByTestId('team-block-team-1')).queryByText('Alpha')).not.toBeInTheDocument();

    rerender(
      <AgentWatchlist
        {...defaultProps}
        watchlists={lists}
        activeListId="later"
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
        prefs={controlledPrefs}
        onPrefsChange={handlePrefsChange}
      />
    );

    expect(screen.getByRole('button', { name: 'Collapse Core Dev Swarm' })).toBeInTheDocument();
    expect(within(screen.getByTestId('team-block-team-1')).getByText('Alpha')).toBeInTheDocument();
    expect(within(screen.getByTestId('team-block-team-1')).getByText('Beta')).toBeInTheDocument();
  });

  it('batches list additions and removals from a multi-selection context menu', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        selectedAgentIds={new Set(['agent-1', 'agent-2'])}
        watchlists={[
          { id: 'inbox', name: 'Inbox', entries: [{ type: 'agent', agentId: 'agent-1' }, { type: 'agent', agentId: 'agent-2' }] },
          { id: 'later', name: 'Later', entries: [] },
        ]}
      />
    );
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row')!;

    fireEvent.contextMenu(agentRow);
    fireEvent.mouseEnter(screen.getByRole('button', { name: 'Add Selected to List' }));
    fireEvent.click(screen.getByRole('button', { name: '1. Later' }));

    expect(mockOnAddAgentsToList).toHaveBeenCalledWith('later', ['agent-1', 'agent-2']);
    expect(defaultProps.onAddToList).not.toHaveBeenCalled();

    fireEvent.contextMenu(agentRow);
    fireEvent.mouseEnter(screen.getByRole('button', { name: 'Remove Selected from List' }));
    fireEvent.click(screen.getByRole('button', { name: '1. Inbox' }));

    expect(mockOnRemoveAgentsFromList).toHaveBeenCalledWith('inbox', ['agent-1', 'agent-2']);
    expect(defaultProps.onRemoveFromList).not.toHaveBeenCalled();
  });

  it('reorders custom watchlist tabs while keeping All fixed', async () => {
    const lists: Watchlist[] = [
      { id: 'today', name: 'Today', entries: [] },
      { id: 'later', name: 'Later', entries: [] },
      { id: 'ops', name: 'Ops', entries: [] },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        watchlists={lists}
        activeListId="today"
      />
    );
    const todayTab = screen.getByTitle('Today');
    const opsTab = screen.getByTitle('Ops');
    setRect(todayTab, 100, 40);

    fireEvent.mouseDown(opsTab);
    fireEvent.mouseMove(todayTab, { clientY: 110 });
    fireEvent.mouseUp(todayTab, { clientY: 110 });

    await waitFor(() => expect(mockOnWatchlistsChange).toHaveBeenCalledWith([
      { id: 'ops', name: 'Ops', entries: [] },
      { id: 'today', name: 'Today', entries: [] },
      { id: 'later', name: 'Later', entries: [] },
    ]));
    expect(screen.getByRole('button', { name: 'All' })).toBeInTheDocument();
  });

  it('renders sorted team members as individual rows by default', async () => {
    const agents: AgentConfig[] = [
      { session_id: 'agent-1', session_name: 'Alpha', agent_class: 'Coder', folder: 'C:/test', is_off: false },
      { session_id: 'agent-2', session_name: 'Beta', agent_class: 'Architect', folder: 'C:/test', is_off: false },
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    const telemetry: Record<string, AgentTelemetry> = {
      'agent-1': { ...sampleTelemetry['agent-1'], query_count: 10 },
      'agent-2': { ...sampleTelemetry['agent-2'], query_count: 30, current_status: 'idle' },
      'agent-3': { ...sampleTelemetry['agent-1'], session_id: 'agent-3', query_count: 20 },
    };
    seedProjections({ telemetry });
    const { container } = render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        offAgentIds={new Set()}
        prefs={{ ...defaultPrefs, sort: { column_id: 'query_count', direction: 'desc' } }}
        onPrefsChange={mockOnPrefsChange}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    expect(screen.queryByTestId('team-block-team-1')).not.toBeInTheDocument();
    const rowText = Array.from(container.querySelectorAll('.watchlist-row')).map((row) => row.textContent);
    expect(rowText[0]).toContain('Beta');
    expect(rowText[1]).toContain('Gamma');
    expect(rowText[2]).toContain('Alpha');
  });

  it('keeps sorted flattened teams without collapse controls', () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        prefs={{ ...defaultPrefs, sort: { column_id: 'agent_name', direction: 'asc' }, collapsed_team_ids: ['team-1'] }}
        onPrefsChange={mockOnPrefsChange}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    expect(screen.queryByTestId('team-block-team-1')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Expand Core Dev Swarm' })).not.toBeInTheDocument();
    expect(screen.getByText('Alpha')).toBeInTheDocument();
    expect(screen.getByText('Beta')).toBeInTheDocument();
  });

  it('renders team blocks when a sort is active and preserving sorted team grouping', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        prefs={{ ...defaultPrefs, sort: { column_id: 'agent_name', direction: 'asc' }, preserve_team_grouping_when_sorted: true }}
        onPrefsChange={mockOnPrefsChange}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    expect(screen.getByTestId('team-block-team-1')).toBeInTheDocument();
    expect(screen.getByText('Core Dev Swarm')).toBeInTheDocument();
  });

  it('adds a dragged solo agent to a team when dropped on the team header', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(screen.getByText('Gamma').closest('.watchlist-row')!);
    fireEvent.mouseUp(screen.getByTestId('team-header-team-1'));

    expect(mockOnAddAgentToTeam).toHaveBeenCalledWith('team-1', 'agent-3');
  });

  it('moves a dragged team member to another team when dropped on that team header', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[
          { id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] },
          { id: 'team-2', name: 'Support Swarm', agentIds: ['agent-3'] },
        ]}
      />
    );

    fireEvent.mouseDown(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);
    fireEvent.mouseUp(screen.getByTestId('team-header-team-2'));

    expect(mockOnAddAgentToTeam).toHaveBeenCalledWith('team-2', 'agent-1');
  });

  it('moves a dragged team member next to the target team in All Agents', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[
          { id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] },
          { id: 'team-2', name: 'Support Swarm', agentIds: ['agent-3'] },
        ]}
      />
    );

    fireEvent.mouseDown(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);
    fireEvent.mouseUp(screen.getByTestId('team-header-team-2'));

    expect(mockOnAddAgentToTeam).toHaveBeenCalledWith('team-2', 'agent-1');
    expect(mockOnReorderAgents).toHaveBeenCalledWith(['agent-2', 'agent-3', 'agent-1']);
  });

  it('reorders team members within the team', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(within(screen.getByTestId('team-block-team-1')).getByText('Beta').closest('.watchlist-row')!);
    fireEvent.mouseUp(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);

    expect(mockOnReorderTeamMember).toHaveBeenCalledWith('team-1', 'agent-2', 'agent-1', 'before');
    expect(mockOnAddAgentToTeam).not.toHaveBeenCalled();
  });

  it('reorders a team member after another member when dropped on the lower half', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );
    const alphaRow = within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!;
    const betaRow = within(screen.getByTestId('team-block-team-1')).getByText('Beta').closest('.watchlist-row')!;
    setRect(betaRow, 100, 40);

    fireEvent.mouseDown(alphaRow);
    fireEvent.mouseMove(betaRow, { clientY: 135 });
    fireEvent.mouseUp(betaRow, { clientY: 135 });

    expect(mockOnReorderTeamMember).toHaveBeenCalledWith('team-1', 'agent-1', 'agent-2', 'after');
  });

  it('adds a solo agent to a team when dropped on a team member row', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(screen.getByText('Gamma').closest('.watchlist-row')!);
    fireEvent.mouseUp(within(screen.getByTestId('team-block-team-1')).getByText('Beta').closest('.watchlist-row')!);

    expect(mockOnAddAgentToTeam).toHaveBeenCalledWith('team-1', 'agent-3');
    expect(mockOnReorderAgents).not.toHaveBeenCalled();
  });

  it('adds a solo watchlist row to a team when dropped on a team member row', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        watchlists={[
          {
            id: 'today',
            name: 'Today',
            entries: [
              { type: 'agent', agentId: 'agent-3' },
              { type: 'team', teamId: 'team-1' },
            ],
          },
        ]}
        activeListId="today"
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(screen.getByText('Gamma').closest('.watchlist-row')!);
    fireEvent.mouseUp(within(screen.getByTestId('team-block-team-1')).getByText('Beta').closest('.watchlist-row')!);

    expect(mockOnAddAgentToTeam).toHaveBeenCalledWith('team-1', 'agent-3');
    expect(mockOnWatchlistsChange).not.toHaveBeenCalled();
  });

  it('highlights the whole team block when a solo agent is dragged over a team member row', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(screen.getByText('Gamma').closest('.watchlist-row')!);
    fireEvent.mouseEnter(within(screen.getByTestId('team-block-team-1')).getByText('Beta').closest('.watchlist-row')!);

    expect(screen.getByTestId('team-block-team-1')).toHaveClass('team-drop-inside');
  });

  it('places a solo agent before a team when dropped on the upper edge of the team', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );
    const beforeZone = screen.getByTestId('team-drop-before-team-1');

    fireEvent.mouseDown(screen.getByText('Gamma').closest('.watchlist-row')!);
    fireEvent.mouseEnter(beforeZone);
    fireEvent.mouseUp(beforeZone);

    expect(mockOnAddAgentToTeam).not.toHaveBeenCalled();
    expect(mockOnReorderAgents).toHaveBeenCalledWith(['agent-3', 'agent-1', 'agent-2']);
  });

  it('reorders team blocks inside a watchlist', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        watchlists={[
          {
            id: 'today',
            name: 'Today',
            entries: [{ type: 'team', teamId: 'team-1' }, { type: 'team', teamId: 'team-2' }],
          },
        ]}
        activeListId="today"
        teams={[
          { id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1'] },
          { id: 'team-2', name: 'Support Swarm', agentIds: ['agent-2'] },
        ]}
      />
    );

    fireEvent.mouseDown(screen.getByTestId('team-header-team-2'));
    fireEvent.mouseEnter(screen.getByTestId('team-header-team-1'));
    fireEvent.mouseUp(screen.getByTestId('team-header-team-1'));

    await waitFor(() => expect(mockOnWatchlistsChange).toHaveBeenCalledWith([
      {
        id: 'today',
        name: 'Today',
        agentIds: [],
        entries: [{ type: 'team', teamId: 'team-2' }, { type: 'team', teamId: 'team-1' }],
      },
    ]));
  });

  it('reorders a team when dropped on another teams member row', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        watchlists={[
          {
            id: 'today',
            name: 'Today',
            entries: [{ type: 'team', teamId: 'team-1' }, { type: 'team', teamId: 'team-2' }],
          },
        ]}
        activeListId="today"
        teams={[
          { id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1'] },
          { id: 'team-2', name: 'Support Swarm', agentIds: ['agent-2'] },
        ]}
      />
    );

    fireEvent.mouseDown(screen.getByTestId('team-header-team-2'));
    fireEvent.mouseEnter(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);
    fireEvent.mouseUp(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);

    await waitFor(() => expect(mockOnWatchlistsChange).toHaveBeenCalledWith([
      {
        id: 'today',
        name: 'Today',
        agentIds: [],
        entries: [{ type: 'team', teamId: 'team-2' }, { type: 'team', teamId: 'team-1' }],
      },
    ]));
  });

  it('reorders a team relative to a solo row inside a watchlist', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        watchlists={[
          {
            id: 'today',
            name: 'Today',
            entries: [
              { type: 'agent', agentId: 'agent-3' },
              { type: 'team', teamId: 'team-1' },
            ],
          },
        ]}
        activeListId="today"
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(screen.getByTestId('team-header-team-1'));
    fireEvent.mouseEnter(screen.getByText('Gamma').closest('.watchlist-row')!);
    fireEvent.mouseUp(screen.getByText('Gamma').closest('.watchlist-row')!);

    await waitFor(() => expect(mockOnWatchlistsChange).toHaveBeenCalledWith([
      {
        id: 'today',
        name: 'Today',
        agentIds: ['agent-3'],
        entries: [
          { type: 'team', teamId: 'team-1' },
          { type: 'agent', agentId: 'agent-3' },
        ],
      },
    ]));
  });

  it('removes a dragged team member from its team when dropped on a solo row', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);
    fireEvent.mouseEnter(screen.getByText('Gamma').closest('.watchlist-row')!);
    fireEvent.mouseUp(screen.getByText('Gamma').closest('.watchlist-row')!);

    expect(mockOnRemoveAgentFromTeam).toHaveBeenCalledWith('team-1', 'agent-1', 'agent-3', 'before');
  });

  it('extracts a team member to a team edge in a watchlist with one atomic callback', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        watchlists={[
          {
            id: 'today',
            name: 'Today',
            entries: [{ type: 'team', teamId: 'team-1' }],
          },
        ]}
        activeListId="today"
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );
    const beforeZone = screen.getByTestId('team-drop-before-team-1');

    fireEvent.mouseDown(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);
    fireEvent.mouseEnter(beforeZone);
    fireEvent.mouseUp(beforeZone);

    expect(mockOnRemoveAgentFromTeamAtEntry).toHaveBeenCalledWith(
      'team-1',
      'agent-1',
      { type: 'team', teamId: 'team-1' },
      'before',
      'today',
    );
    expect(mockOnRemoveAgentFromTeam).not.toHaveBeenCalled();
    expect(mockOnWatchlistsChange).not.toHaveBeenCalled();
  });

  it('keeps a team member below the remaining team when dragged out in All Agents', async () => {
    const agents: AgentConfig[] = [
      ...sampleAgents,
      { session_id: 'agent-3', session_name: 'Gamma', agent_class: 'QA', folder: 'C:/test', is_off: false },
    ];
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={agents}
        teams={[{ id: 'team-1', name: 'Core Dev Swarm', agentIds: ['agent-1', 'agent-2'] }]}
      />
    );

    fireEvent.mouseDown(within(screen.getByTestId('team-block-team-1')).getByText('Alpha').closest('.watchlist-row')!);
    fireEvent.mouseUp(screen.getByText('Gamma').closest('.watchlist-row')!);

    expect(mockOnRemoveAgentFromTeam).toHaveBeenCalledWith('team-1', 'agent-1', 'agent-3', 'before');
    expect(mockOnReorderAgents).toHaveBeenCalledWith(['agent-2', 'agent-1', 'agent-3']);
  });

  it('switches to single-agent context when right-clicking outside a multi-selection', async () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        selectedAgentIds={new Set(['agent-1'])}
      />
    );
    const betaRow = screen.getByText('Beta').closest('.watchlist-row');

    fireEvent.contextMenu(betaRow!);

    expect(mockOnSelectionChange).toHaveBeenCalledWith(new Set(['agent-2']));
    expect(screen.getByRole('button', { name: 'Rename' })).not.toBeDisabled();
  });

  it('disables Pause for already off agents', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Beta').closest('.watchlist-row');
    
    fireEvent.contextMenu(agentRow!);

    const pauseButton = screen.getByText('Pause').closest('button');
    expect(pauseButton).toBeDisabled();
    expect(pauseButton).toHaveClass('opacity-50');
  });

  it('triggers onPause action', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Alpha').closest('.watchlist-row');
    
    fireEvent.contextMenu(agentRow!);
    fireEvent.click(screen.getByText('Pause'));

    expect(mockOnPause).toHaveBeenCalledWith('agent-1');
  });

  it('shows Start instead of Restart for off agents', async () => {
    render(<AgentWatchlist {...defaultProps} />);
    const agentRow = screen.getByText('Beta').closest('.watchlist-row');

    fireEvent.contextMenu(agentRow!);

    expect(screen.getByText('Start Session')).toBeInTheDocument();
    expect(screen.queryByText('Restart Session')).not.toBeInTheDocument();
  });

  it('offers Resume for a confirmed pause and Retry Pause for an unconfirmed stop', () => {
    const observe = (current_status: string) => seedProjections({
      telemetry: { ...sampleTelemetry, 'agent-2': { ...sampleTelemetry['agent-2'], current_status } },
    });
    observe('Paused');
    render(<AgentWatchlist {...defaultProps} />);
    fireEvent.contextMenu(screen.getByText('Beta').closest('.watchlist-row')!);

    expect(screen.getByRole('button', { name: 'Resume' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'New Session' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: 'Start Session' })).not.toBeInTheDocument();

    act(() => observe('Stop unconfirmed'));
    expect(screen.getByRole('button', { name: 'Retry Pause' })).toBeEnabled();
    expect(screen.getByTestId('context-start')).toBeDisabled();
    expect(screen.getByRole('button', { name: 'New Session' })).toBeDisabled();
  });

  it('shows last_queried column header when visible in prefs', () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        prefs={defaultPrefs}
        onPrefsChange={mockOnPrefsChange}
        interactions={defaultInteractions}
      />
    );
    expect(screen.getByText('Last')).toBeInTheDocument();
  });

  it('displays the newest Last Queried timestamp from telemetry or persisted fallback', () => {
    const recent = new Date(Date.now() - 30 * 1000).toISOString();
    const older = new Date(Date.now() - 5 * 60 * 1000).toISOString();
    seedProjections({
      telemetry: {
        ...sampleTelemetry,
        'agent-1': { ...sampleTelemetry['agent-1'], last_query_timestamp: older },
      },
    });
    render(
      <AgentWatchlist
        {...defaultProps}
        prefs={defaultPrefs}
        onPrefsChange={mockOnPrefsChange}
        interactions={{ 'agent-1': recent }}
      />
    );

    expect(screen.getByText('30s ago')).toBeInTheDocument();
  });

  it('hides uptime column when not visible in prefs', () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        prefs={defaultPrefs}
        onPrefsChange={mockOnPrefsChange}
        interactions={defaultInteractions}
      />
    );
    expect(screen.queryByText('Up')).not.toBeInTheDocument();
  });

  it.each([
    ['observed', 'configured-model', 'observed-model'],
    ['configured', 'configured-model', undefined],
    ['default', undefined, undefined],
  ])('shows no %s model line in team or plain rows', (_, model, observedModel) => {
    const agents = sampleAgents.map((agent) => ({ ...agent, provider: 'codex', is_off: false, model }));
    seedProjections({ telemetry: Object.fromEntries(agents.map(({ session_id }) => [session_id, {
      ...sampleTelemetry['agent-1'],
      session_id,
      observed_model: observedModel ? {
        model: observedModel, source: 'selected' as const, provider: 'codex', provider_session_id: 'conversation', generation: 1,
      } : undefined,
    }])) });
    for (const showProvider of [false, true]) {
      const columns = defaultPrefs.columns.map((column) =>
        column.id === 'provider_model' ? { ...column, visible: showProvider } : column);
      const { unmount } = render(
        <AgentWatchlist
          {...defaultProps}
          agents={agents}
          offAgentIds={new Set<string>()}
          teams={[{ id: 'team-1', name: 'Team', agentIds: ['agent-1'] }]}
          prefs={{ ...defaultPrefs, columns }}
        />,
      );
      for (const name of ['Alpha', 'Beta']) {
        const row = screen.getByLabelText(`Agent ${name}`);
        // Status dot, name and one cell per visible column. Anything more adds a grid line.
        expect(row.children).toHaveLength(2 + columns.filter(({ visible }) => visible).length);
        expect(row).not.toHaveTextContent(/configured-model|observed-model|Model not reported/);
      }
      expect(screen.queryAllByTitle('Codex')).toHaveLength(showProvider ? 2 : 0);
      unmount();
    }
  });

  it('describes models to assistive technology and sorts by them', () => {
    const agents = sampleAgents.map((agent, index) => ({
      ...agent, provider: 'codex', is_off: false, model: index ? 'beta' : 'alpha',
    }));
    const observed = { model: 'zeta', source: 'selected' as const, provider: 'codex', provider_session_id: 'fresh-conversation', generation: 1 };
    const metrics = { ...sampleTelemetry['agent-1'], observed_model: observed };
    seedProjections({ telemetry: { 'agent-1': metrics } });
    const props = { ...defaultProps, agents, offAgentIds: new Set<string>() };
    const { rerender } = render(<AgentWatchlist {...props} />);
    expect(screen.getByLabelText('Agent Alpha')).toHaveAccessibleDescription(
      'zeta. Selected in the provider. Saved model: alpha.',
    );

    const prefs: WatchlistPrefs = {
      ...defaultPrefs,
      columns: [{ id: 'provider_model', visible: true }],
      sort: { column_id: 'provider_model', direction: 'asc' },
    };
    rerender(<AgentWatchlist {...props} prefs={prefs} />);
    const order = () => screen.getAllByLabelText(/^Agent (Alpha|Beta)$/).map(row => row.getAttribute('aria-label'));
    expect(order()).toEqual(['Agent Beta', 'Agent Alpha']);
    expect(screen.getByLabelText('Agent Beta')).toHaveAccessibleDescription(
      'beta. Provider has not reported a model. Saved model: beta.',
    );
    rerender(<AgentWatchlist {...props} prefs={prefs} offAgentIds={new Set(['agent-1'])} />);
    expect(screen.getByLabelText('Agent Alpha')).toHaveAccessibleDescription(
      'alpha. Provider has not reported a model. Saved model: alpha.',
    );
    expect(order()).toEqual(['Agent Alpha', 'Agent Beta']);
    rerender(<AgentWatchlist {...props} prefs={prefs} />);
    act(() => seedProjections({ telemetry: {
      'agent-1': { ...metrics, observed_model: { ...observed, source: 'last_turn', model: 'aardvark' } },
    } }));
    expect(screen.getByLabelText('Agent Alpha')).toHaveAccessibleDescription(
      'aardvark. Reported on the last turn. Saved model: alpha.',
    );
    expect(order()).toEqual(['Agent Alpha', 'Agent Beta']);
  });

  it('formats known provider names in the provider column', () => {
    render(
      <AgentWatchlist
        {...defaultProps}
        agents={[
          {
            ...sampleAgents[0],
            provider: 'antigravity',
            model: 'planner',
          },
        ]}
        prefs={{
          ...defaultPrefs,
          columns: defaultPrefs.columns.map((column) =>
            column.id === 'provider_model' ? { ...column, visible: true } : column,
          ),
        }}
        onPrefsChange={mockOnPrefsChange}
        interactions={defaultInteractions}
      />
    );

    expect(screen.getByText('Antigravity')).toBeInTheDocument();
  });

  describe('drag activation', () => {
    it('does not apply the dragging treatment to a plain press', () => {
      render(<AgentWatchlist {...defaultProps} />);
      const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;

      fireEvent.mouseDown(alphaRow, { clientX: 40, clientY: 20 });

      expect(alphaRow).not.toHaveClass('opacity-50');
      expect(screen.getByTestId('watchlist-scroll')).not.toHaveClass('watchlist-dragging');
    });

    it('ignores pointer jitter below the activation threshold', () => {
      render(<AgentWatchlist {...defaultProps} />);
      const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;
      setRect(alphaRow, 0, 40);

      fireEvent.mouseDown(alphaRow, { clientX: 40, clientY: 20 });
      fireEvent.mouseMove(alphaRow, { clientX: 42, clientY: 21 });

      expect(alphaRow).not.toHaveClass('opacity-50');
      expect(screen.getByTestId('watchlist-scroll')).not.toHaveClass('watchlist-dragging');
    });

    it('activates once the pointer travels past the activation threshold', () => {
      render(<AgentWatchlist {...defaultProps} />);
      const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;
      setRect(alphaRow, 0, 40);

      fireEvent.mouseDown(alphaRow, { clientX: 40, clientY: 20 });
      fireEvent.mouseMove(alphaRow, { clientX: 40, clientY: 32 });

      expect(alphaRow).toHaveClass('opacity-50');
      expect(screen.getByTestId('watchlist-scroll')).toHaveClass('watchlist-dragging');
    });

    it('activates when the pointer reaches another row', () => {
      render(<AgentWatchlist {...defaultProps} />);
      const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;
      const betaRow = screen.getByText('Beta').closest('.watchlist-row')!;
      setRect(betaRow, 40, 40);

      fireEvent.mouseDown(alphaRow, { clientX: 40, clientY: 20 });
      fireEvent.mouseMove(betaRow, { clientX: 40, clientY: 50 });

      expect(alphaRow).toHaveClass('opacity-50');
      expect(betaRow).toHaveClass('drag-over-before');
    });

    it('clears the dragging treatment when the drag ends', () => {
      render(<AgentWatchlist {...defaultProps} />);
      const alphaRow = screen.getByText('Alpha').closest('.watchlist-row')!;
      const betaRow = screen.getByText('Beta').closest('.watchlist-row')!;
      setRect(betaRow, 40, 40);

      fireEvent.mouseDown(alphaRow, { clientX: 40, clientY: 20 });
      fireEvent.mouseMove(betaRow, { clientX: 40, clientY: 50 });
      fireEvent.mouseUp(betaRow, { clientX: 40, clientY: 50 });

      expect(screen.getByTestId('watchlist-scroll')).not.toHaveClass('watchlist-dragging');
      expect(screen.getByText('Alpha').closest('.watchlist-row')!).not.toHaveClass('opacity-50');
    });

    it('leaves list tabs undimmed until a drag reaches another tab', () => {
      render(
        <AgentWatchlist
          {...defaultProps}
          watchlists={[
            { id: 'today', name: 'Today', entries: [] },
            { id: 'ops', name: 'Ops', entries: [] },
          ]}
        />
      );
      const todayTab = screen.getByTitle('Today');
      const opsTab = screen.getByTitle('Ops');
      setRect(todayTab, 100, 40);

      fireEvent.mouseDown(opsTab);
      expect(opsTab).not.toHaveClass('opacity-50');

      fireEvent.mouseMove(todayTab, { clientY: 110 });
      expect(opsTab).toHaveClass('opacity-50');
    });
  });
});
