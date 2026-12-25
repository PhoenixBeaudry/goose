import {
  createContext,
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import {
  CornerDownRight,
  GitFork,
  Maximize2,
  Minimize2,
  PanelRight,
  ShieldQuestion,
  X,
} from 'lucide-react';
import type { Worker } from '../../acp/team';
import { useIntl } from '../../i18n';
import { cn } from '../../utils';
import { escapeBidiControls } from '../../utils/textDirection';
import { useNavigationContextSafe } from '../Layout/NavigationContext';
import { Button } from '../ui/button';
import { labels } from './messages';
import { useTeam } from './useTeam';
import { WorkerDetails } from './WorkerDetails';
import { needsAttention, Progress, WorkerStatus } from './WorkerStatus';

const AgentLinks = createContext<{ open: (workerId: string) => void; workers: Worker[] } | null>(
  null
);
const Summary = createContext<ReactNode>(null);

export function TeamSummary() {
  return useContext(Summary);
}

export function AgentLink({ workerId }: { workerId: string }) {
  const links = useContext(AgentLinks);
  const intl = useIntl();
  if (!links) return null;
  const worker = links.workers.find((entry) => entry.id === workerId);
  return (
    <button
      type="button"
      onClick={() => links.open(workerId)}
      className="flex w-full items-center gap-2 border-t border-border-primary px-4 py-2 text-xs hover:bg-background-secondary"
    >
      <PanelRight className="size-3.5" />
      <span className="me-auto">{intl.formatMessage(labels.open)}</span>{' '}
      {worker && <WorkerStatus worker={worker} />}
    </button>
  );
}

function workerTree(workers: Worker[]) {
  const ids = new Set(workers.map((worker) => worker.id));
  const children = new Map<string, Worker[]>();
  for (const worker of workers) {
    const key = ids.has(worker.parentId) ? worker.parentId : '';
    const siblings = children.get(key) ?? [];
    siblings.push(worker);
    children.set(key, siblings);
  }
  function visit(parent: string, depth: number): { worker: Worker; depth: number }[] {
    return (children.get(parent) ?? []).flatMap((worker) => [
      { worker, depth },
      ...visit(worker.id, depth + 1),
    ]);
  }
  return visit('', 0);
}

function Roster({
  workers,
  selected,
  select,
}: {
  workers: Worker[];
  selected: string;
  select: (id: string) => void;
}) {
  const active = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    active.current?.scrollIntoView?.({ block: 'nearest' });
  }, [selected, workers.length]);
  return (
    <ul className="max-h-[27dvh] shrink-0 overflow-auto border-b border-border-primary px-2 py-2 @2xl/team:w-[34%] @2xl/team:max-h-none @2xl/team:border-b-0 @2xl/team:border-e">
      {workerTree(workers).map(({ worker, depth }) => (
        <li key={worker.id} style={{ paddingInlineStart: Math.min(depth, 4) * 12 }}>
          <button
            type="button"
            ref={selected === worker.id ? active : undefined}
            aria-pressed={selected === worker.id}
            onClick={() => select(worker.id)}
            className={cn(
              'w-full rounded-lg p-2 text-start transition-colors hover:bg-background-secondary',
              selected === worker.id &&
                'bg-background-secondary ring-1 ring-inset ring-border-primary'
            )}
          >
            <div className="flex items-center gap-2">
              {depth > 0 && <CornerDownRight className="size-3 shrink-0 text-text-secondary" />}
              <span className="truncate text-sm font-medium" dir="auto">
                {escapeBidiControls(worker.title)}
              </span>{' '}
              <span className="ms-auto shrink-0">
                <WorkerStatus worker={worker} />
              </span>
            </div>
            <div className="mt-0.5 flex items-center gap-2 text-xs text-text-secondary">
              <span className="truncate capitalize">{escapeBidiControls(worker.role)}</span>
              {worker.activeTool && (
                <code className="truncate">{escapeBidiControls(worker.activeTool)}</code>
              )}
              {worker.dependsOn.length > 0 && (
                <span className="ms-auto">
                  <GitFork className="inline size-3" /> {worker.dependsOn.length}
                </span>
              )}
            </div>
          </button>
        </li>
      ))}
    </ul>
  );
}

interface TeamWorkspaceProps {
  sessionId: string;
  enabled: boolean;
  busy: boolean;
  direct: boolean;
  questionId?: string;
  children: ReactNode;
}

export function TeamWorkspace({
  sessionId,
  enabled,
  busy,
  direct,
  questionId,
  children,
}: TeamWorkspaceProps) {
  const intl = useIntl();
  const panelId = useId();
  const navigation = useNavigationContextSafe();
  const [selected, select] = useState<string>();
  const [expanded, setExpanded] = useState(false);
  const trigger = useRef<HTMLElement | null>(null);
  const panel = useRef<HTMLElement>(null);
  const workerId = selected ?? (direct ? sessionId : undefined);
  const { workers, detail, stale, refresh } = useTeam(sessionId, workerId, enabled, busy);
  const current = workers.find((worker) => worker.id === workerId);
  const first =
    workers.find((worker) => worker.status === 'waiting') ??
    workers.find((worker) => worker.status === 'running') ??
    workers.filter(needsAttention).at(-1) ??
    workers.at(-1);
  const open = Boolean(workerId);

  useEffect(() => {
    if (!open || direct) return;
    trigger.current = document.activeElement as HTMLElement;
    panel.current?.focus();
    return () => trigger.current?.focus();
  }, [open, direct]);

  const summary = workers.length > 0 && (
    <button
      type="button"
      aria-expanded={open}
      aria-controls={panelId}
      onClick={() => select(open ? undefined : first?.id)}
      className="no-drag mx-auto mb-2 flex w-[calc(100%-2rem)] max-w-3xl shrink-0 items-center gap-3 rounded-xl border border-border-primary px-3 py-2 text-text-primary hover:bg-background-secondary"
    >
      <GitFork className="size-4 -rotate-90" />
      <span className="text-sm font-medium">{intl.formatMessage(labels.team)}</span>
      {stale ? (
        <span className="me-auto text-xs">{intl.formatMessage(labels.reconnect)}</span>
      ) : (
        <Progress workers={workers} />
      )}
      <PanelRight className="size-4 shrink-0 text-text-secondary" />
    </button>
  );

  return (
    <div className="@container/chat relative flex h-full min-h-0 flex-1 bg-background-primary">
      {!direct && (
        <AgentLinks.Provider value={{ open: select, workers: stale ? [] : workers }}>
          <Summary.Provider value={summary}>
            <div
              className={cn(
                'min-w-0 flex-1',
                open && 'invisible',
                open && !expanded && '@min-[48rem]/chat:visible'
              )}
            >
              {children}
            </div>
          </Summary.Provider>
        </AgentLinks.Provider>
      )}
      {workerId && (
        <aside
          data-team-panel
          ref={panel}
          id={panelId}
          tabIndex={-1}
          aria-label={intl.formatMessage(labels.team)}
          onKeyDown={(event) => {
            if (!direct && event.key === 'Escape') select(undefined);
          }}
          className={cn(
            '@container/team no-drag absolute inset-0 z-[65] flex flex-col border-s border-border-primary bg-background-primary text-text-primary outline-none',
            !expanded &&
              !direct &&
              '@min-[48rem]/chat:static @min-[48rem]/chat:w-[40%] @min-[48rem]/chat:min-w-[340px] @min-[48rem]/chat:max-w-lg'
          )}
        >
          <div
            className={cn(
              'flex shrink-0 items-center gap-2 px-4 pb-2 pt-4',
              navigation &&
                !navigation.isNavExpanded &&
                (window.electron.platform === 'darwin' ? 'pl-32' : 'pl-14'),
              !expanded && !direct && '@min-[48rem]/chat:pl-4'
            )}
          >
            <GitFork className="size-4 -rotate-90" />
            <h2 className="text-base font-semibold">{intl.formatMessage(labels.team)}</h2>
            <span className="text-sm tabular-nums text-text-secondary">{workers.length}</span>
            <div className="ms-auto flex gap-1">
              {!direct && (
                <>
                  <Button
                    size="xs"
                    shape="round"
                    variant="ghost"
                    className="hidden @min-[48rem]/chat:inline-flex"
                    aria-label={intl.formatMessage(expanded ? labels.dock : labels.expand)}
                    onClick={() => setExpanded(!expanded)}
                  >
                    {expanded ? <Minimize2 /> : <Maximize2 />}
                  </Button>
                  <Button
                    size="xs"
                    shape="round"
                    variant="ghost"
                    aria-label={intl.formatMessage(labels.close)}
                    onClick={() => select(undefined)}
                  >
                    <X />
                  </Button>
                </>
              )}
            </div>
          </div>
          <div className="flex items-center gap-2 border-b border-border-primary px-4 pb-3">
            {stale ? (
              <>
                <span role="status" className="text-xs text-text-secondary">
                  {intl.formatMessage(labels.reconnect)}
                </span>
                <Button size="xs" variant="outline" disabled={!enabled} onClick={refresh}>
                  {intl.formatMessage(labels.retry)}
                </Button>
              </>
            ) : (
              workers.length > 0 && <Progress workers={workers} />
            )}
          </div>
          {questionId && !direct && (
            <button
              type="button"
              aria-controls={questionId}
              className="flex shrink-0 items-center gap-2 border-b border-border-primary bg-amber-500/10 px-4 py-2 text-sm font-medium text-amber-800 hover:bg-amber-500/20 dark:text-amber-200"
              onClick={() => {
                select(undefined);
                requestAnimationFrame(() => {
                  const card = document.getElementById(questionId);
                  card?.scrollIntoView?.({ block: 'center' });
                  card?.focus({ preventScroll: true });
                });
              }}
            >
              <ShieldQuestion className="size-4" />
              {intl.formatMessage(labels.respond)}
            </button>
          )}
          <div className="flex min-h-0 flex-1 flex-col @2xl/team:flex-row">
            {workers.length > 0 && <Roster workers={workers} selected={workerId} select={select} />}
            {current ? (
              <WorkerDetails
                key={current.id}
                sessionId={sessionId}
                workers={workers}
                worker={current}
                select={select}
                detail={detail}
                stale={stale}
                refresh={refresh}
              />
            ) : (
              !stale && (
                <div role="status" className="p-4 text-sm text-text-secondary">
                  {intl.formatMessage(detail ? labels.missing : labels.loading)}
                </div>
              )
            )}
          </div>
        </aside>
      )}
    </div>
  );
}
