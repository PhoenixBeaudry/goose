import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import {
  acpChatSessionActions,
  acpChatSessionStore,
  useAcpChatSessionSnapshot,
} from '../acp/chatSessionStore';
import {
  requestAcpElicitation,
  resolveAcpElicitationRequest,
  cancelAcpElicitationRequestsForSession,
} from '../acp/elicitationRequests';
import { IntlTestWrapper } from '../i18n/test-utils';
import { ChatState } from '../types/chatState';
import { getElicitationContent } from '../types/message';
import ElicitationRequest from './ElicitationRequest';

const parent = 'parent';

function Question() {
  const snapshot = useAcpChatSessionSnapshot(parent);
  const content = snapshot?.messages[0] && getElicitationContent(snapshot.messages[0]);
  if (content?.data.actionType !== 'elicitation') return null;
  return (
    <ElicitationRequest
      actionRequiredContent={content}
      isCancelledMessage={!!content.data.isCancelled}
      isClicked={!!content.data.isSubmitted}
      onSubmit={async (id, data) => resolveAcpElicitationRequest(parent, id, data)}
    />
  );
}

function setup(options: string[], workerId?: string, managed = true) {
  const response = requestAcpElicitation(
    {
      mode: 'form',
      sessionId: parent,
      message: 'Where should we save the report?',
      requestedSchema: {
        type: 'object',
        properties: { answer: { type: 'string' } },
        required: ['answer'],
      },
      _meta: {
        goose: {
          askUser: {
            requester: workerId ? 'Writer' : 'Goose',
            workerId,
            rationale: 'The destination affects who can read the report.',
            options,
          },
        },
      },
    },
    managed
  );
  render(<Question />, { wrapper: IntlTestWrapper });
  return { response, user: userEvent.setup() };
}

afterEach(() => {
  cancelAcpElicitationRequestsForSession(parent);
  acpChatSessionActions.deleteSnapshot(parent);
});

describe('Native agent questions', () => {
  it('routes a worker decision through the parent, with no implicit recommendation acceptance', async () => {
    acpChatSessionActions.startPromptAttempt(parent, 'turn');
    const { response, user } = setup(['Local folder', 'Shared drive'], 'worker-1');
    expect(screen.getByText('Writer')).toBeInTheDocument();
    expect(screen.getByText(/worker-1/)).toBeInTheDocument();
    expect(screen.getByText(/destination affects/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Send answer' })).toBeDisabled();
    const first = screen.getByRole('radio', { name: /Local folder.*Recommended/ });
    expect(first).not.toBeChecked();
    await user.click(first);
    await user.click(screen.getByRole('button', { name: 'Send answer' }));
    await expect(response).resolves.toEqual({
      action: 'accept',
      content: { answer: 'Local folder' },
    });
    expect(screen.getByRole('status')).toHaveTextContent('Local folder');
    expect(acpChatSessionStore.getSnapshot(parent)?.chatState).toBe(ChatState.Streaming);
    expect(acpChatSessionStore.getSnapshot('worker-1')).toBeUndefined();
  });

  it('supports a custom answer by keyboard even when options are present', async () => {
    const { response, user } = setup(['Local', 'Shared']);
    await user.click(screen.getByRole('radio', { name: 'Shared' }));
    await user.type(
      screen.getByRole('textbox', { name: 'Your answer' }),
      '  In the project docs  '
    );
    await user.keyboard('{Control>}{Enter}{/Control}');
    await expect(response).resolves.toEqual({
      action: 'accept',
      content: { answer: 'In the project docs' },
    });
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument();
  });

  it('declines a free-form question, hides an untrusted identity and returns an idle parent to idle', async () => {
    const { response, user } = setup([], undefined, false);
    expect(screen.getByText('External backend')).toBeInTheDocument();
    expect(screen.queryByText('Goose')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Skip' }));
    await expect(response).resolves.toEqual({ action: 'decline' });
    expect(screen.getByRole('status')).toHaveTextContent('Skipped');
    expect(acpChatSessionStore.getSnapshot(parent)?.chatState).toBe(ChatState.Idle);
  });
});
