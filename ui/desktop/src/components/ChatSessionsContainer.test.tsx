import { render } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import ChatSessionsContainer from './ChatSessionsContainer';
import { subscribeToAcpRecovery } from '../acp/acpConnection';
import { acpChatSessionController } from '../acp/chatSessionController';
import type { LiveVoiceController } from '../liveVoice/useLiveVoice';

vi.mock('react-router', () => ({
  useSearchParams: () => [new URLSearchParams('resumeSessionId=session-1')],
}));

vi.mock('./BaseChat', () => ({
  default: ({ sessionId }: { sessionId: string }) => <div>{sessionId}</div>,
}));

vi.mock('../acp/acpConnection', () => ({
  subscribeToAcpRecovery: vi.fn(),
}));

vi.mock('../acp/chatSessionController', () => ({
  acpChatSessionController: {
    restoreSession: vi.fn().mockResolvedValue(undefined),
  },
}));

describe('ChatSessionsContainer', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('prioritizes the visible session and discards a stale restore queue', async () => {
    let onRecoveryChanged!: (recovering: boolean) => void;
    vi.mocked(subscribeToAcpRecovery).mockImplementation((listener) => {
      onRecoveryChanged = listener;
      return () => undefined;
    });
    render(
      <ChatSessionsContainer
        setChat={vi.fn()}
        activeSessions={['session-1', 'session-2', 'session-3', 'session-4'].map((sessionId) => ({
          sessionId,
        }))}
        liveVoice={{
          activeSessionId: null,
          liveVoiceSessionId: null,
          phase: 'idle',
          muted: false,
          start: vi.fn(),
          stop: vi.fn(),
          toggleMute: vi.fn(),
        }}
      />
    );
    const restore = vi.mocked(acpChatSessionController.restoreSession);
    onRecoveryChanged(false);
    expect(restore.mock.calls).toEqual([['session-1'], ['session-4']]);
    onRecoveryChanged(true);
    await Promise.resolve();
    expect(restore).toHaveBeenCalledTimes(2);
    onRecoveryChanged(false);
    await Promise.resolve();
    expect(restore).toHaveBeenCalledTimes(6);
  });

  it('restores active chat sessions after ACP reconnects', () => {
    let onRecoveryChanged: ((recovering: boolean) => void) | undefined;
    vi.mocked(subscribeToAcpRecovery).mockImplementation((listener) => {
      onRecoveryChanged = listener;
      return () => undefined;
    });

    render(
      <ChatSessionsContainer
        setChat={vi.fn()}
        activeSessions={[{ sessionId: 'session-1' }, { sessionId: 'session-2' }]}
        liveVoice={
          {
            activeSessionId: null,
            liveVoiceSessionId: null,
            phase: 'idle',
            muted: false,
            start: vi.fn(),
            stop: vi.fn(),
            toggleMute: vi.fn(),
          } satisfies LiveVoiceController
        }
      />
    );

    onRecoveryChanged?.(false);

    expect(acpChatSessionController.restoreSession).toHaveBeenCalledTimes(2);
    expect(acpChatSessionController.restoreSession).toHaveBeenCalledWith('session-1');
    expect(acpChatSessionController.restoreSession).toHaveBeenCalledWith('session-2');
  });
});
