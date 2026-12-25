import {
  CircleAlert,
  CircleCheck,
  CircleDashed,
  CircleHelp,
  CirclePause,
  CircleStop,
  CircleX,
  Clock3,
  Hourglass,
  LoaderCircle,
  ShieldQuestion,
} from 'lucide-react';
import type { Worker } from '../../acp/team';
import { useIntl } from '../../i18n';
import { cn } from '../../utils';
import { labels } from './messages';

const neutral = { color: 'text-text-secondary', bar: 'bg-background-tertiary' };
const amber = { color: 'text-amber-700 dark:text-amber-300', bar: 'bg-amber-500' };
const states = {
  queued: { icon: Clock3, ...neutral },
  pendingDependency: { icon: Hourglass, ...neutral },
  running: { icon: LoaderCircle, color: 'text-blue-700 dark:text-blue-300', bar: 'bg-blue-500' },
  waiting: { icon: ShieldQuestion, ...amber },
  succeeded: {
    icon: CircleCheck,
    color: 'text-emerald-700 dark:text-emerald-300',
    bar: 'bg-emerald-500',
  },
  partial: { icon: CircleDashed, ...amber },
  blocked: { icon: CircleAlert, ...amber },
  failed: { icon: CircleX, color: 'text-red-700 dark:text-red-300', bar: 'bg-red-500' },
  cancelled: { icon: CircleStop, ...neutral },
  interrupted: { icon: CirclePause, ...amber },
  unverified: { icon: CircleHelp, ...neutral },
};

export function workerState(worker: Worker) {
  // A blocked process can still start. A blocked outcome has already ended the task.
  if (worker.status === 'blocked') return 'pendingDependency';
  if (worker.status === 'completed') return worker.outcome ?? 'unverified';
  if (worker.status === 'failed' && worker.outcome === 'blocked') return 'blocked';
  return worker.status;
}

export function needsAttention(worker: Worker) {
  return ['waiting', 'interrupted', 'partial', 'blocked', 'failed'].includes(workerState(worker));
}

export function WorkerStatus({ worker }: { worker: Worker }) {
  const intl = useIntl();
  const state = workerState(worker);
  const { icon: Icon, color } = states[state];
  return (
    <span className={cn('inline-flex shrink-0 items-center gap-1.5 text-xs', color)}>
      <Icon className={cn('size-3.5', state === 'running' && 'motion-safe:animate-spin')} />
      {intl.formatMessage(labels[state])}
    </span>
  );
}

export function Progress({ workers }: { workers: Worker[] }) {
  const intl = useIntl();
  const done = workers.filter((w) => workerState(w) === 'succeeded').length;
  const running = workers.filter((w) => w.status === 'running').length;
  const attention = workers.filter(needsAttention).length;
  return (
    <div className="flex min-w-0 flex-1 items-center gap-2 text-xs tabular-nums">
      <span
        className="flex h-1 min-w-5 max-w-24 flex-1 gap-0.5 overflow-hidden rounded"
        aria-hidden
      >
        {workers.map((worker) => (
          <span
            key={worker.id}
            className={cn('flex-1 rounded-sm', states[workerState(worker)].bar)}
          />
        ))}
      </span>
      <span className="truncate">
        {intl.formatMessage(labels.done, { done, total: workers.length })}
      </span>
      {attention > 0 ? (
        <span className="shrink-0 text-amber-700 dark:text-amber-300">
          {intl.formatMessage(labels.attention, { count: attention })}
        </span>
      ) : (
        running > 0 && (
          <span className="shrink-0 text-blue-700 dark:text-blue-300">
            {intl.formatMessage(labels.runningCount, { count: running })}
          </span>
        )
      )}
    </div>
  );
}
