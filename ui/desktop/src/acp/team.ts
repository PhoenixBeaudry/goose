import { RequestError } from '@agentclientprotocol/sdk/unstable';
import type { GetAgentTeamResponse_unstable } from '@aaif/goose-acp-client';
import { getAcpClient } from './acpConnection';

export type Team = GetAgentTeamResponse_unstable;
export type Worker = Team['workers'][number];
export type Activity = Team['activity'][number];
export type WorkerAction = 'cancel' | 'steer';

export async function getTeam(sessionId: string, workerId?: string): Promise<Team> {
  const client = await getAcpClient();
  try {
    return await client.goose.sessionTeam_unstable({ sessionId, workerId });
  } catch (error) {
    if (
      workerId &&
      error instanceof RequestError &&
      error.code === RequestError.resourceNotFound().code
    ) {
      // A saved tool response can outlive the worker it points at.
      return client.goose.sessionTeam_unstable({ sessionId });
    }
    throw error;
  }
}

export async function controlWorker(
  sessionId: string,
  workerId: string,
  action: WorkerAction,
  instruction?: string
) {
  const client = await getAcpClient();
  await client.goose.sessionTeamControl_unstable({ sessionId, workerId, action, instruction });
}
