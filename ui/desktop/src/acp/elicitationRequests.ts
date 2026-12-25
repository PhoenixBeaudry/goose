import type {
  CreateElicitationRequest,
  CreateElicitationResponse,
  ElicitationContentValue,
  ElicitationSchema,
} from '@agentclientprotocol/sdk/unstable';
import { v7 as uuidv7 } from 'uuid';
import { isRecord } from './adapter/shared';
import type { AgentQuestion } from '../types/message';
import { acpChatSessionActions, acpElicitationUserInputRequestId } from './chatSessionStore';

type SessionScopedFormElicitationRequest = CreateElicitationRequest & {
  mode: 'form';
  sessionId: string;
  requestedSchema: ElicitationSchema;
};

export interface AcpElicitationRequest {
  id: string;
  sessionId: string;
  request: SessionScopedFormElicitationRequest;
  requester?: string;
  question?: AgentQuestion;
  expiresAt?: number;
}

interface PendingElicitationRequest {
  request: AcpElicitationRequest;
  resolve: (response: CreateElicitationResponse) => void;
  timeoutId: ReturnType<typeof setTimeout>;
}

const pendingRequests = new Map<string, PendingElicitationRequest>();
export const ACP_ELICITATION_TIMEOUT_SECONDS = 300;

function parseQuestion(ask: unknown, schema: ElicitationSchema): AgentQuestion | undefined {
  if (!isRecord(ask) || typeof ask.requester !== 'string' || !ask.requester.trim()) return;
  const fields = schema.properties;
  if (!fields || Object.keys(fields).length !== 1 || fields.answer?.type !== 'string') return;
  return {
    options: Array.isArray(ask.options)
      ? [
          ...new Set(
            ask.options.filter(
              (value): value is string => typeof value === 'string' && !!value.trim()
            )
          ),
        ]
      : [],
    rationale: typeof ask.rationale === 'string' ? ask.rationale.trim() : undefined,
    workerId: typeof ask.workerId === 'string' ? ask.workerId : undefined,
  };
}

function releaseRequest(request: AcpElicitationRequest) {
  const inputId = acpElicitationUserInputRequestId(request.id);
  if (request.question) {
    acpChatSessionActions.resolveUserInputRequest(request.sessionId, inputId, true);
  } else {
    acpChatSessionActions.resolveUserInputRequest(request.sessionId, inputId);
  }
}

export async function requestAcpElicitation(
  request: CreateElicitationRequest,
  isManagedBackend = false
): Promise<CreateElicitationResponse> {
  if (!isSessionScopedFormElicitation(request)) {
    return cancelledElicitationResponse();
  }

  const goose = request._meta?.goose;
  const meta = isRecord(goose) ? goose : {};
  const question = parseQuestion(meta.askUser, request.requestedSchema);
  const requester = isManagedBackend
    ? question && isRecord(meta.askUser)
      ? meta.askUser.requester
      : meta.elicitationRequester
    : undefined;
  const timeoutMs = Math.min(
    ACP_ELICITATION_TIMEOUT_SECONDS * 1000,
    typeof meta.elicitationRemainingMs === 'number' ? meta.elicitationRemainingMs : Infinity
  );
  if (timeoutMs <= 0) return cancelledElicitationResponse();
  const elicitationRequest: AcpElicitationRequest = {
    id: `acp_elicitation_${uuidv7()}`,
    sessionId: request.sessionId,
    request,
    question,
    expiresAt: Date.now() + timeoutMs,
    requester: typeof requester === 'string' ? requester.trim() || undefined : undefined,
  };
  const key = elicitationRequestKey(elicitationRequest.sessionId, elicitationRequest.id);

  return new Promise<CreateElicitationResponse>((resolve) => {
    const timeoutId = setTimeout(() => {
      const pending = pendingRequests.get(key);
      if (!pending) {
        return;
      }

      pendingRequests.delete(key);
      acpChatSessionActions.setElicitationStatus(
        elicitationRequest.sessionId,
        elicitationRequest.id,
        'cancelled'
      );
      releaseRequest(elicitationRequest);
      pending.resolve(cancelledElicitationResponse());
    }, timeoutMs);

    pendingRequests.set(key, { request: elicitationRequest, resolve, timeoutId });
    acpChatSessionActions.applyElicitationRequest(elicitationRequest);
  });
}

export function resolveAcpElicitationRequest(
  sessionId: string,
  elicitationId: string,
  userData: Record<string, unknown>
): boolean {
  const key = elicitationRequestKey(sessionId, elicitationId);
  const pending = pendingRequests.get(key);
  if (!pending) {
    return false;
  }

  const question = pending.request.question;
  const skip = question && Object.keys(userData).length === 0;
  const answer = typeof userData.answer === 'string' ? userData.answer.trim() : '';
  if (question && !skip && !answer) return false;

  pendingRequests.delete(key);
  clearTimeout(pending.timeoutId);
  acpChatSessionActions.setElicitationStatus(
    sessionId,
    elicitationId,
    skip ? 'declined' : question ? { answer } : 'submitted'
  );
  releaseRequest(pending.request);
  pending.resolve(
    skip ? { action: 'decline' } : acceptedElicitationResponse(question ? { answer } : userData)
  );
  return true;
}

// Once the socket has closed, only the new connection can answer a reissued form.
export function discardDisconnectedElicitations(): void {
  for (const pending of pendingRequests.values()) {
    clearTimeout(pending.timeoutId);
    pending.resolve(cancelledElicitationResponse());
  }
  pendingRequests.clear();
}

export function cancelAcpElicitationRequestsForSession(sessionId: string): void {
  for (const [key, pending] of pendingRequests) {
    if (pending.request.sessionId === sessionId) {
      pendingRequests.delete(key);
      clearTimeout(pending.timeoutId);
      acpChatSessionActions.setElicitationStatus(sessionId, pending.request.id, 'cancelled');
      pending.resolve(cancelledElicitationResponse());
    }
  }
}

function isSessionScopedFormElicitation(
  request: CreateElicitationRequest
): request is SessionScopedFormElicitationRequest {
  return request.mode === 'form' && 'sessionId' in request && typeof request.sessionId === 'string';
}

function acceptedElicitationResponse(userData: Record<string, unknown>): CreateElicitationResponse {
  return {
    action: 'accept',
    content: userData as Record<string, ElicitationContentValue>,
  };
}

function cancelledElicitationResponse(): CreateElicitationResponse {
  return { action: 'cancel' };
}

function elicitationRequestKey(sessionId: string, elicitationId: string): string {
  return `${sessionId}\u0000${elicitationId}`;
}
