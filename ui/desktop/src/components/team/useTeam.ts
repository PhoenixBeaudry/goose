import { useEffect, useReducer, useRef, useState } from 'react';
import { getTeam, type Team, type Worker } from '../../acp/team';

export function isActive(worker: Worker) {
  return ['running', 'queued', 'blocked', 'waiting'].includes(worker.status);
}

export function useTeam(
  sessionId: string,
  workerId: string | undefined,
  enabled: boolean,
  busy: boolean
) {
  const [snapshot, setSnapshot] = useState<{ workerId?: string; team: Team }>();
  const [failed, setFailed] = useState(false);
  const [visible, setVisible] = useState(!document.hidden);
  const [version, refresh] = useReducer((n: number) => n + 1, 0);
  const live = useRef(false);
  const pending = useRef<Promise<Team> | null>(null);

  useEffect(() => {
    const update = () => setVisible(!document.hidden);
    document.addEventListener('visibilitychange', update);
    return () => document.removeEventListener('visibilitychange', update);
  }, []);

  useEffect(() => {
    if (!enabled || !visible) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    let delay = 1500;

    async function poll() {
      if (document.hidden) return;
      // An ACP request cannot be aborted. Serialize worker changes and ignore late replies.
      if (pending.current) await pending.current.catch(() => {});
      if (disposed || document.hidden) return;
      try {
        pending.current = getTeam(sessionId, workerId);
        const team = await pending.current;
        if (disposed) return;
        setSnapshot({ workerId, team });
        setFailed(false);
        live.current = team.workers.some(isActive);
        if (!busy && !live.current && !workerId) return;
        delay = live.current ? 1200 : busy ? 2500 : 5000;
      } catch {
        if (disposed) return;
        setFailed(true);
        if (!busy && !live.current && !workerId) return;
        delay = Math.min(30000, delay * 2);
      } finally {
        pending.current = null;
      }
      timer = setTimeout(poll, delay);
    }
    void poll();
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [busy, enabled, sessionId, workerId, version, visible]);

  return {
    workers: snapshot?.team.workers ?? [],
    detail: snapshot?.workerId === workerId ? snapshot?.team : undefined,
    stale: failed || !enabled,
    refresh,
  };
}
