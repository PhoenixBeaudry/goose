import { useRef, useState } from 'react';
import {
  ArrowDown,
  ArrowUp,
  Bot,
  ChevronRight,
  CircleAlert,
  CornerDownRight,
  FileCode,
  FileText,
  MessageSquareText,
  ShieldQuestion,
  Square,
  Terminal,
} from 'lucide-react';
import {
  controlWorker,
  type Activity,
  type Team,
  type Worker,
  type WorkerAction,
} from '../../acp/team';
import { useIntl } from '../../i18n';
import { cn } from '../../utils';
import { errorMessage } from '../../utils/conversionUtils';
import { escapeBidiControls } from '../../utils/textDirection';
import { Button } from '../ui/button';
import { ScrollArea, type ScrollAreaHandle } from '../ui/scroll-area';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../ui/tabs';
import { labels } from './messages';
import { isActive } from './useTeam';
import { needsAttention, WorkerStatus } from './WorkerStatus';

const events = {
  user: { icon: MessageSquareText, label: labels.prompt },
  assistant: { icon: Bot, label: labels.assistant },
  tool: { icon: Terminal, label: labels.tool },
  result: { icon: FileText, label: labels.toolResult },
  error: { icon: CircleAlert, label: labels.error },
  approval: { icon: ShieldQuestion, label: labels.approval },
};

function ActivityItem({ item }: { item: Activity }) {
  const intl = useIntl();
  const { icon: Icon, label } = events[item.kind];
  const tool = item.kind === 'tool' || item.kind === 'result';
  const text = escapeBidiControls(item.text);
  const expandable = tool && (text.length > 180 || text.split('\n').length > 4);
  const body = (
    <div
      dir="auto"
      className={cn('whitespace-pre-wrap [overflow-wrap:anywhere]', tool && 'font-mono text-xs')}
    >
      {text}
    </div>
  );
  return (
    <li className="relative ms-2.5 border-s border-border-primary ps-5 pb-4 last:border-transparent">
      <Icon
        className={cn(
          'absolute -start-2.5 top-0 size-5 rounded bg-background-primary p-0.5 text-text-secondary',
          item.kind === 'error' && 'text-red-700 dark:text-red-300',
          item.kind === 'approval' && 'text-amber-700 dark:text-amber-300'
        )}
      />
      <div className="flex items-center gap-2 text-xs leading-5 mb-1">
        <span className="font-medium">{intl.formatMessage(label)}</span>
        {item.toolName && (
          <code className="min-w-0 truncate text-text-secondary" title={item.toolName}>
            {escapeBidiControls(item.toolName)}
          </code>
        )}
        <time
          dateTime={item.timestamp}
          className="ms-auto shrink-0 tabular-nums text-text-secondary"
        >
          {intl.formatTime(item.timestamp, {
            hour: 'numeric',
            minute: '2-digit',
            second: '2-digit',
          })}
        </time>
      </div>
      {expandable ? (
        <details className="group rounded-lg bg-background-secondary p-2">
          <summary className="flex cursor-pointer items-center gap-1 text-xs">
            <ChevronRight className="size-3.5 shrink-0 group-open:rotate-90" />
            <code className="truncate">{text.slice(0, 130)}</code>
          </summary>
          <div className="mt-2 max-h-60 overflow-auto">{body}</div>
        </details>
      ) : (
        body
      )}
    </li>
  );
}

function Timeline({ detail, stale }: { detail?: Team; stale: boolean }) {
  const intl = useIntl();
  const area = useRef<ScrollAreaHandle>(null);
  const [following, setFollowing] = useState(true);
  if (!detail?.activity.length) {
    return (
      <p className="py-8 text-center text-sm text-text-secondary">
        {intl.formatMessage(stale ? labels.reconnect : detail ? labels.noActivity : labels.loading)}
      </p>
    );
  }
  return (
    <div className="relative h-full">
      <ScrollArea autoScroll ref={area} onScrollChange={setFollowing} className="h-full">
        {detail.truncated && (
          <p className="mt-3 text-center text-xs text-text-secondary">
            {intl.formatMessage(labels.recent)}
          </p>
        )}
        <ol className="p-4 text-sm text-text-primary">
          {detail.activity.map((item) => (
            <ActivityItem key={item.id} item={item} />
          ))}
        </ol>
      </ScrollArea>
      {!following && (
        <Button
          size="xs"
          onClick={() => area.current?.scrollToBottom()}
          className="absolute bottom-2 left-1/2 -translate-x-1/2"
        >
          <ArrowDown />
          {intl.formatMessage(labels.latest)}
        </Button>
      )}
    </div>
  );
}

interface SelectionProps {
  worker: Worker;
  workers: Worker[];
  select: (id: string) => void;
}

function Assignment({ worker, workers, select }: SelectionProps) {
  const intl = useIntl();
  const related = (id: string) => {
    const other = workers.find((w) => w.id === id);
    return other ? (
      <button className="flex flex-wrap items-center gap-1.5 text-start" onClick={() => select(id)}>
        <span className="underline underline-offset-2">{escapeBidiControls(other.title)}</span>{' '}
        <WorkerStatus worker={other} />
      </button>
    ) : (
      <code>{id}</code>
    );
  };
  const rows = [
    [labels.role, escapeBidiControls(worker.role)],
    [
      labels.note,
      worker.note && <span className="whitespace-pre-wrap">{escapeBidiControls(worker.note)}</span>,
    ],
    [
      labels.acceptance,
      worker.acceptance && (
        <span className="whitespace-pre-wrap">{escapeBidiControls(worker.acceptance)}</span>
      ),
    ],
    [
      labels.execution,
      [
        worker.external ? intl.formatMessage(labels.external) : 'Goose',
        intl.formatMessage(worker.background ? labels.background : labels.foreground),
      ].join(' · '),
    ],
    [labels.model, [worker.provider, worker.model].filter(Boolean).join(' / ')],
    [
      labels.parent,
      workers.some((w) => w.id === worker.parentId)
        ? related(worker.parentId)
        : intl.formatMessage(labels.coordinator),
    ],
    [
      labels.dependsOn,
      worker.dependsOn.length > 0 && (
        <ul>
          {worker.dependsOn.map((id) => (
            <li key={id}>{related(id)}</li>
          ))}
        </ul>
      ),
    ],
    [
      labels.files,
      worker.files.length > 0 && (
        <ul>
          {worker.files.map((file) => (
            <li key={file} className="flex gap-1">
              <FileCode className="mt-0.5 size-3.5 shrink-0" />
              <code dir="ltr">{escapeBidiControls(file)}</code>
            </li>
          ))}
        </ul>
      ),
    ],
    [
      labels.created,
      intl.formatDate(worker.createdAt, { dateStyle: 'medium', timeStyle: 'short' }),
    ],
    [
      labels.updated,
      intl.formatDate(worker.updatedAt, { dateStyle: 'medium', timeStyle: 'short' }),
    ],
    [labels.session, <code key="id">{worker.id}</code>],
  ] as const;
  return (
    <div className="p-4 text-sm text-text-primary [overflow-wrap:anywhere]">
      <p className="mb-4 whitespace-pre-wrap" dir="auto">
        {escapeBidiControls(worker.title)}
      </p>
      <dl className="space-y-3 text-xs">
        {rows.map(
          ([label, value]) =>
            value && (
              <div key={label.id} className="grid grid-cols-[minmax(5rem,30%)_1fr] gap-2">
                <dt className="text-text-secondary">{intl.formatMessage(label)}</dt>
                <dd>{value}</dd>
              </div>
            )
        )}
      </dl>
    </div>
  );
}

interface ControlProps {
  sessionId: string;
  worker: Worker;
  stale: boolean;
  refresh: () => void;
}

function WorkerControls({ sessionId, worker, stale, refresh }: ControlProps) {
  const intl = useIntl();
  const [input, setInput] = useState('');
  const [confirm, setConfirm] = useState(false);
  const [sending, setSending] = useState(false);
  const [feedback, setFeedback] = useState('');
  const [error, setError] = useState('');
  const disabled = sending || stale;
  async function submit(action: WorkerAction) {
    if (disabled) return;
    setSending(true);
    setFeedback('');
    setError('');
    try {
      await controlWorker(
        sessionId,
        worker.id,
        action,
        action === 'steer' ? input.trim() : undefined
      );
      setInput('');
      setFeedback(intl.formatMessage(action === 'steer' ? labels.sent : labels.stopping));
      refresh();
    } catch (e) {
      setError(intl.formatMessage(labels.actionFailed, { error: errorMessage(e) }));
    } finally {
      setSending(false);
      setConfirm(false);
    }
  }
  if (!worker.canCancel && !worker.canSteer) return null;
  return (
    <div className="shrink-0 border-t border-border-primary p-3 text-xs">
      {error && (
        <p role="alert" className="mb-2 break-words text-red-700 dark:text-red-300">
          {error}
        </p>
      )}
      {feedback && (
        <p role="status" className="mb-2 text-text-secondary">
          {feedback}
        </p>
      )}
      {confirm && worker.canCancel ? (
        <div className="flex flex-wrap items-center justify-end gap-2">
          <strong className="me-auto">{intl.formatMessage(labels.confirm)}</strong>
          <Button size="sm" variant="ghost" onClick={() => setConfirm(false)}>
            {intl.formatMessage(labels.keep)}
          </Button>
          <Button
            size="sm"
            disabled={disabled}
            variant="destructive"
            onClick={() => void submit('cancel')}
          >
            {intl.formatMessage(labels.cancel)}
          </Button>
        </div>
      ) : (
        <form
          className="flex items-center justify-end gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            if (input.trim() && worker.canSteer) void submit('steer');
          }}
        >
          {worker.canSteer && (
            <div className="flex min-w-0 flex-1 items-center gap-1 rounded-lg border border-border-primary p-1 ps-2 focus-within:border-border-inverse">
              <input
                value={input}
                disabled={disabled}
                className="min-w-0 flex-1 bg-transparent text-sm outline-none"
                aria-label={intl.formatMessage(labels.steer)}
                placeholder={intl.formatMessage(labels.instruction)}
                onChange={(event) => {
                  setInput(event.target.value);
                  setFeedback('');
                }}
              />
              <Button
                type="submit"
                size="xs"
                shape="round"
                disabled={disabled || !input.trim()}
                aria-label={intl.formatMessage(labels.steer)}
              >
                <ArrowUp />
              </Button>
            </div>
          )}
          {worker.canCancel && (
            <Button
              size="sm"
              type="button"
              variant="outline"
              disabled={disabled}
              onClick={() => setConfirm(true)}
            >
              <Square className="size-3" />
              {intl.formatMessage(labels.cancel)}
            </Button>
          )}
        </form>
      )}
    </div>
  );
}

export function WorkerDetails(props: SelectionProps & ControlProps & { detail?: Team }) {
  const { worker, detail, stale } = props;
  const intl = useIntl();
  const output = isActive(worker) ? undefined : worker.result;
  const [tab, setTab] = useState(output && needsAttention(worker) ? 'output' : 'activity');
  const parent = props.workers.find((w) => w.id === worker.parentId);
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      <div className="px-4 pt-3 pb-2">
        {parent && (
          <button
            onClick={() => props.select(parent.id)}
            className="mb-1 flex w-full items-center gap-1 text-xs text-text-secondary hover:text-text-primary"
          >
            <CornerDownRight className="size-3 shrink-0" />
            <span className="truncate">{escapeBidiControls(parent.title)}</span>
          </button>
        )}
        <h3
          className="line-clamp-2 text-sm font-semibold [overflow-wrap:anywhere]"
          title={worker.title}
          dir="auto"
        >
          {escapeBidiControls(worker.title)}
        </h3>
        <div className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-text-secondary">
          <WorkerStatus worker={worker} />
          <span title={worker.provider} className="max-w-full truncate">
            {worker.model}
          </span>
          <span>{intl.formatMessage(labels.toolCount, { count: worker.toolCount })}</span>
          <span>{intl.formatMessage(labels.tokens, { count: worker.tokens })}</span>
        </div>
        {tab !== 'output' && output && needsAttention(worker) && (
          <button
            type="button"
            className="mt-2 flex w-full items-center gap-2 rounded-md bg-background-secondary px-2 py-1.5 text-start text-xs hover:bg-background-tertiary"
            onClick={() => setTab('output')}
          >
            <span className="line-clamp-2 flex-1 [overflow-wrap:anywhere]" dir="auto">
              {escapeBidiControls(output)}
            </span>
            <ChevronRight className="size-3.5 shrink-0" />
          </button>
        )}
      </div>
      <Tabs
        className="min-h-0 flex-1"
        value={tab === 'output' && !output ? 'activity' : tab}
        onValueChange={setTab}
      >
        <TabsList className="gap-1 rounded-none border-b border-border-primary px-3 pb-2 overflow-x-auto">
          <TabsTrigger value="activity">{intl.formatMessage(labels.activity)}</TabsTrigger>
          <TabsTrigger value="assignment">{intl.formatMessage(labels.assignment)}</TabsTrigger>
          {output && <TabsTrigger value="output">{intl.formatMessage(labels.output)}</TabsTrigger>}
        </TabsList>
        <TabsContent value="activity" className="min-h-0 flex-1 mt-0">
          <Timeline detail={detail} stale={stale} />
        </TabsContent>
        <TabsContent value="assignment" className="min-h-0 flex-1 mt-0 overflow-auto">
          <Assignment {...props} />
        </TabsContent>
        {output && (
          <TabsContent
            value="output"
            className="min-h-0 flex-1 mt-0 whitespace-pre-wrap overflow-auto p-4 text-sm text-text-primary [overflow-wrap:anywhere]"
          >
            {escapeBidiControls(output)}
          </TabsContent>
        )}
      </Tabs>
      <WorkerControls {...props} key={isActive(worker) ? 'active' : 'settled'} />
    </div>
  );
}
