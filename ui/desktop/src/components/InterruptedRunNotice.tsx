import { TriangleAlert } from 'lucide-react';
import { defineMessages, useIntl } from '../i18n';
import type { InterruptedRun } from '../types/session';
import { Button } from './ui/button';

const i18n = defineMessages({
  out_of_memory: { id: 'interruptedRun.oom', defaultMessage: 'The server ran out of memory.' },
  server_restarted: { id: 'interruptedRun.restart', defaultMessage: 'The server restarted.' },
  interrupted: { id: 'interruptedRun.unknown', defaultMessage: 'The run stopped unexpectedly.' },
  advice: {
    id: 'interruptedRun.advice',
    defaultMessage: 'Saved progress is still here. Check what finished before continuing.',
  },
  draft: { id: 'interruptedRun.draft', defaultMessage: 'Draft continuation' },
  prompt: {
    id: 'interruptedRun.prompt',
    defaultMessage:
      'Review the saved progress and current files. Continue only unfinished work. Ask before repeating any action with external effects.',
  },
});

function backendHost() {
  const url = window.appConfig?.get('GOOSE_EXTERNAL_BACKEND_URL');
  if (typeof url !== 'string' || !url) return;
  try {
    return new URL(url).hostname;
  } catch {
    return;
  }
}

export function InterruptedRunNotice({
  run,
  onDraft,
}: {
  run: InterruptedRun;
  onDraft?: (text: string) => void;
}) {
  const intl = useIntl();
  const host = backendHost();
  return (
    <div
      role="alert"
      className="flex gap-2 rounded-xl bg-amber-500/10 p-3 text-sm text-text-primary"
    >
      <TriangleAlert className="mt-0.5 size-4 shrink-0 text-amber-700 dark:text-amber-300" />
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
        <div className="min-w-0 flex-1 basis-72">
          <div className="flex flex-wrap items-baseline gap-x-2">
            <strong>{intl.formatMessage(i18n[run.reason])}</strong>
            {host && <code className="break-all text-xs text-text-secondary">{host}</code>}
          </div>
          <p className="mt-1 text-xs">{intl.formatMessage(i18n.advice)}</p>
        </div>
        {onDraft && (
          <Button
            variant="outline"
            type="button"
            size="sm"
            onClick={() => onDraft(intl.formatMessage(i18n.prompt))}
          >
            {intl.formatMessage(i18n.draft)}
          </Button>
        )}
      </div>
    </div>
  );
}
