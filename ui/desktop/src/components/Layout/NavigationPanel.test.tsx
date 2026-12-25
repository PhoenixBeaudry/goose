import { act, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { acpChatSessionActions, acpChatSessionStore } from '../../acp/chatSessionStore';
import { acpDeleteSession } from '../../acp/sessions';
import { AppEvents } from '../../constants/events';
import { IntlTestWrapper } from '../../i18n/test-utils';
import { TooltipProvider } from '../ui/Tooltip';
import { Navigation } from './NavigationPanel';

const open = vi.hoisted(() => vi.fn());
const navigate = vi.hoisted(() => vi.fn());
const session = {
  id: 'one',
  name: 'Token project',
  createdAt: '2026-05-01T03:05:00Z',
  updatedAt: '2026-05-01T03:05:00Z',
};
vi.mock('../../acp/sessions', () => ({ acpDeleteSession: vi.fn().mockResolvedValue(undefined) }));
vi.mock('./NavigationContext', () => ({ useNavigationContext: () => ({ isNavExpanded: true }) }));
vi.mock('../ConfigContext', () => ({ useConfig: () => ({ extensionsList: [] }) }));
vi.mock('../../hooks/useNavigationSessions', () => ({
  useNavigationSessions: () => ({
    recentSessions: [session],
    recentSessionsByProject: [],
    activeSessionId: 'one',
    fetchSessions: vi.fn(),
    handleNavClick: navigate,
    handleSessionClick: open,
  }),
}));

function setup() {
  const user = userEvent.setup();
  render(
    <MemoryRouter>
      <TooltipProvider>
        <Navigation activeLiveVoiceSessionId={null} />
      </TooltipProvider>
    </MemoryRouter>,
    { wrapper: IntlTestWrapper }
  );
  return { user, trash: screen.getByRole('button', { name: /Delete session.*Token project/ }) };
}

afterEach(() => {
  acpChatSessionActions.deleteSnapshot('one');
  vi.clearAllMocks();
});

describe('Chats sidebar', () => {
  it('confirms deletion in place and clears the deleted chat only after success', async () => {
    const { user, trash } = setup();
    acpChatSessionActions.setMessages('one', []);
    const deleted = vi.fn();
    window.addEventListener(AppEvents.SESSION_DELETED, deleted, { once: true });
    await user.click(trash);
    expect(open).not.toHaveBeenCalled();
    expect(acpDeleteSession).not.toHaveBeenCalled();
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Cancel' }));
    expect(acpDeleteSession).not.toHaveBeenCalled();
    await user.click(trash);
    await user.click(
      within(screen.getByRole('dialog')).getByRole('button', { name: 'Delete Session' })
    );
    expect(acpDeleteSession).toHaveBeenCalledExactlyOnceWith('one');
    expect(acpChatSessionStore.getSnapshot('one')).toBeUndefined();
    expect(deleted).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledWith('/');
  });

  it('does not delete a running chat, even when it starts after confirmation opens', async () => {
    const { user, trash } = setup();
    await user.click(trash);
    acpChatSessionActions.startPromptAttempt('one', 'turn');
    await user.click(
      within(screen.getByRole('dialog')).getByRole('button', { name: 'Delete Session' })
    );
    expect(acpDeleteSession).not.toHaveBeenCalled();
    act(() => {
      window.dispatchEvent(
        new CustomEvent(AppEvents.SESSION_STATUS_UPDATE, {
          detail: { sessionId: 'one', streamState: 'streaming' },
        })
      );
    });
    await user.click(trash);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(open).not.toHaveBeenCalled();
  });
});
