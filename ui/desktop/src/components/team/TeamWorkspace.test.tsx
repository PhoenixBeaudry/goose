import { act, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { controlWorker, getTeam, type Team, type Worker } from '../../acp/team';
import { IntlTestWrapper } from '../../i18n/test-utils';
import { TeamSummary, TeamWorkspace } from './TeamWorkspace';
import ToolCallWithResponse from '../ToolCallWithResponse';

vi.mock('../../acp/team', () => ({ getTeam: vi.fn(), controlWorker: vi.fn() }));

const timestamp = '2026-12-25T10:08:00Z';
const engineer: Worker = {
  id: 'child',
  title: 'Implement token accounting',
  parentId: 'coordinator',
  role: 'engineer',
  createdAt: timestamp,
  updatedAt: timestamp,
  model: 'my-model',
  provider: 'my-provider',
  toolCount: 3,
  tokens: 2345,
  files: ['src/tokens.rs'],
  acceptance: 'Keep all counters accurate.',
  note: 'Ready for verification.',
  background: true,
  external: false,
  dependsOn: [],
  status: 'running',
  canCancel: true,
  canSteer: true,
};
const reviewer: Worker = {
  ...engineer,
  id: 'review',
  title: 'Review limits',
  role: 'reviewer',
  parentId: 'child',
  status: 'completed',
  dependsOn: ['child'],
  result: 'The limit is enforced.',
  canCancel: false,
  canSteer: false,
};
function snapshot(workerId?: string, text = 'Reading worker logs'): Team {
  return {
    workers: [engineer, reviewer],
    truncated: false,
    activity: workerId ? [{ id: 'event', kind: 'tool', toolName: 'read', timestamp, text }] : [],
  };
}

function view(direct = false, enabled = true, busy = false) {
  return (
    <TeamWorkspace
      sessionId={direct ? 'child' : 'coordinator'}
      direct={direct}
      enabled={enabled}
      busy={busy}
    >
      <input aria-label="Parent draft" />
      <ToolCallWithResponse
        sessionId="coordinator"
        isPendingApproval={false}
        isCancelledMessage={false}
        toolRequest={{
          type: 'toolRequest',
          id: 'call',
          toolCall: { status: 'success', value: { name: 'delegate', arguments: {} } },
        }}
        toolResponse={{
          type: 'toolResponse',
          id: 'call',
          toolResult: {
            status: 'success',
            value: { content: [], isError: false, _meta: { subagent_session_id: 'child' } },
          },
        }}
      />
      <TeamSummary />
    </TeamWorkspace>
  );
}

beforeEach(() => {
  vi.mocked(window.electron.getSetting).mockResolvedValue('concise');
  vi.mocked(getTeam).mockImplementation(async (_id, workerId) => snapshot(workerId));
  vi.mocked(controlWorker).mockResolvedValue();
});

afterEach(() => {
  vi.useRealTimers();
  vi.clearAllMocks();
});

describe('Team workspace', () => {
  it('opens the selected child in place and preserves the parent chat and draft', async () => {
    const user = userEvent.setup();
    render(view(), { wrapper: IntlTestWrapper });
    await user.type(screen.getByRole('textbox', { name: 'Parent draft' }), 'pending note');
    await user.click(screen.getByRole('button', { name: 'View agent activity' }));
    expect(await screen.findByText('Reading worker logs')).toBeInTheDocument();
    expect(getTeam).toHaveBeenCalledWith('coordinator', 'child');
    expect(screen.getByText('2,345 tokens')).toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: 'Assignment' }));
    expect(screen.getByText('src/tokens.rs')).toBeInTheDocument();
    expect(screen.getByText('Keep all counters accurate.')).toBeInTheDocument();
    expect(screen.getByText('Goose · Background')).toBeInTheDocument();
    expect(screen.getByText('Ready for verification.')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /Review limits/ }));
    expect(screen.queryByRole('button', { name: 'Stop' })).not.toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: 'Output' }));
    expect(screen.getByText('The limit is enforced.')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Close agent panel' }));
    expect(screen.queryByRole('complementary')).not.toBeInTheDocument();
    expect(screen.getByRole('textbox', { name: 'Parent draft' })).toHaveValue('pending note');
  });

  it('requires confirmation before stopping a worker and sends guidance to that worker only', async () => {
    const user = userEvent.setup();
    render(view(), { wrapper: IntlTestWrapper });
    await user.click(await screen.findByRole('button', { name: /Agents/ }));
    const panel = within(screen.getByRole('complementary'));
    await user.type(panel.getByRole('textbox'), 'Check the reset path{Enter}');
    expect(controlWorker).toHaveBeenCalledWith(
      'coordinator',
      'child',
      'steer',
      'Check the reset path'
    );
    await user.click(panel.getByRole('button', { name: 'Stop' }));
    expect(controlWorker).toHaveBeenCalledTimes(1);
    await user.click(panel.getByRole('button', { name: 'Stop' }));
    expect(controlWorker).toHaveBeenCalledWith('coordinator', 'child', 'cancel', undefined);
  });

  it('opens direct worker sessions as a live read-only panel', async () => {
    const readOnly = { ...engineer, canCancel: false, canSteer: false };
    vi.mocked(getTeam).mockResolvedValueOnce({ ...snapshot('child'), workers: [readOnly] });
    render(view(true), { wrapper: IntlTestWrapper });
    expect(await screen.findByText('Reading worker logs')).toBeInTheDocument();
    expect(getTeam).toHaveBeenCalledWith('child', 'child');
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Stop' })).not.toBeInTheDocument();
  });

  it('discovers workers while the parent runs and pauses when the session is hidden', async () => {
    vi.useFakeTimers();
    vi.mocked(getTeam).mockResolvedValueOnce({ ...snapshot(), workers: [] });
    const { rerender } = render(view(false, true, true), { wrapper: IntlTestWrapper });
    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(screen.queryByRole('button', { name: /Agents/ })).not.toBeInTheDocument();
    await act(() => vi.advanceTimersByTimeAsync(2500));
    expect(screen.getByRole('button', { name: /Agents/ })).toBeInTheDocument();
    rerender(view(false, false));
    await act(() => vi.advanceTimersByTimeAsync(10000));
    expect(getTeam).toHaveBeenCalledTimes(2);
    rerender(view());
    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(getTeam).toHaveBeenCalledTimes(3);
  });

  it('keeps the last activity visible, disables control on failure, and stops polling on unmount', async () => {
    vi.useFakeTimers();
    const { unmount } = render(view(), { wrapper: IntlTestWrapper });
    await act(() => vi.advanceTimersByTimeAsync(0));
    fireEvent.click(screen.getByRole('button', { name: /Agents/ }));
    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(screen.getByText('Reading worker logs')).toBeInTheDocument();
    vi.mocked(getTeam)
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce(snapshot('child', 'Running tests'));
    await act(() => vi.advanceTimersByTimeAsync(1200));
    expect(
      within(screen.getByRole('complementary')).getByText('Updates paused')
    ).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Stop' })).toBeDisabled();
    expect(screen.getByText('Reading worker logs')).toBeInTheDocument();
    await act(() => vi.advanceTimersByTimeAsync(2400));
    expect(screen.getByText('Running tests')).toBeInTheDocument();
    unmount();
    await act(() => vi.advanceTimersByTimeAsync(5000));
    expect(getTeam).toHaveBeenCalledTimes(4);
  });

  it('serializes reads and drops the previous worker response when switching', async () => {
    render(view(), { wrapper: IntlTestWrapper });
    const open = await screen.findByRole('button', { name: /Agents/ });
    let finish!: (response: Team) => void;
    vi.mocked(getTeam).mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      })
    );
    fireEvent.click(open);
    fireEvent.click(screen.getByRole('button', { name: /Review limits/ }));
    expect(getTeam).toHaveBeenCalledTimes(2);
    await act(async () => finish(snapshot('child', 'old activity')));
    expect(getTeam).toHaveBeenLastCalledWith('coordinator', 'review');
    expect(screen.queryByText('old activity')).not.toBeInTheDocument();
    expect(screen.getByText('Reading worker logs')).toBeInTheDocument();
  });
});
