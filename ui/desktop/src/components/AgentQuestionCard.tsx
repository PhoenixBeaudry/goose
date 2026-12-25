import { useState } from 'react';
import { Check, CircleHelp, Clock3, Send } from 'lucide-react';
import type { ActionRequiredData, AgentQuestion } from '../types/message';
import { defineMessages, useIntl } from '../i18n';
import { cn } from '../utils';
import { escapeBidiControls } from '../utils/textDirection';
import { AgentLink } from './team/TeamWorkspace';
import { Button } from './ui/button';

export const questionLabels = defineMessages({
  external: { id: 'agentQuestion.external', defaultMessage: 'External backend' },
  recommended: { id: 'agentQuestion.recommended', defaultMessage: 'Recommended' },
  custom: { id: 'agentQuestion.custom', defaultMessage: 'Write your own answer…' },
  answer: { id: 'agentQuestion.answer', defaultMessage: 'Your answer' },
  send: { id: 'agentQuestion.send', defaultMessage: 'Send answer' },
  skip: { id: 'agentQuestion.skip', defaultMessage: 'Skip' },
  skipped: { id: 'agentQuestion.skipped', defaultMessage: 'Skipped' },
  answered: { id: 'agentQuestion.answered', defaultMessage: 'Answered' },
});

type FormData = Extract<ActionRequiredData, { actionType: 'elicitation' }>;

interface AgentQuestionCardProps {
  data: FormData;
  question: AgentQuestion;
  requester: string;
  remaining: string;
  countdown: string;
  ended?: string;
  disabled: boolean;
  error?: string;
  submit: (data: Record<string, unknown>) => void;
}

export function AgentQuestionCard({
  data,
  question,
  requester,
  remaining,
  countdown,
  ended,
  disabled,
  error,
  submit,
}: AgentQuestionCardProps) {
  const intl = useIntl();
  const [selected, setSelected] = useState<string>();
  const [custom, setCustom] = useState('');
  const answer = selected ?? custom.trim();
  const title = data.id + '-question';
  const hasOptions = question.options.length > 0;

  return (
    <section
      id={data.id}
      tabIndex={-1}
      aria-labelledby={title}
      className="no-drag overflow-hidden rounded-2xl border border-border-primary bg-background-primary text-sm text-text-primary outline-none focus-visible:ring-2"
    >
      <div className="space-y-2 px-4 py-3">
        <div className="flex min-w-0 items-center gap-2 text-xs text-text-secondary">
          {data.isSubmitted ? (
            <Check className="size-4 shrink-0 text-emerald-600" />
          ) : (
            <CircleHelp className="size-4 shrink-0" />
          )}
          <bdi className="truncate font-medium">{escapeBidiControls(requester)}</bdi>
          {question.workerId && (
            <code className="truncate">· {escapeBidiControls(question.workerId)}</code>
          )}
          {!ended && (
            <span
              className="ms-auto inline-flex shrink-0 items-center gap-1 tabular-nums"
              aria-label={countdown}
              title={countdown}
            >
              <Clock3 className="size-3" />
              {remaining}
            </span>
          )}
        </div>
        <h4
          id={title}
          dir="auto"
          className="whitespace-pre-wrap font-medium [overflow-wrap:anywhere]"
        >
          {escapeBidiControls(data.message)}
        </h4>
        {!ended && question.rationale && (
          <p
            dir="auto"
            className="whitespace-pre-wrap text-xs leading-relaxed text-text-secondary [overflow-wrap:anywhere]"
          >
            {escapeBidiControls(question.rationale)}
          </p>
        )}
        {ended && (
          <div role="status" className="text-xs text-text-secondary">
            {ended}
            {data.answer && (
              <p
                dir="auto"
                className="mt-1 whitespace-pre-wrap text-sm text-text-primary [overflow-wrap:anywhere]"
              >
                {escapeBidiControls(data.answer)}
              </p>
            )}
          </div>
        )}
      </div>
      {!ended && (
        <form
          className="space-y-2 px-3 pb-3"
          onSubmit={(event) => {
            event.preventDefault();
            if (!disabled && answer) submit({ answer });
          }}
        >
          {hasOptions && (
            <fieldset aria-labelledby={title} disabled={disabled} className="min-w-0 space-y-1.5">
              {question.options.map((option, index) => (
                <label key={option} className="block cursor-pointer">
                  <input
                    className="peer sr-only"
                    type="radio"
                    name={data.id}
                    checked={selected === option}
                    onChange={() => setSelected(option)}
                    value={option}
                  />
                  <span className="flex flex-wrap items-center gap-2 rounded-xl border border-border-primary px-3 py-2 hover:bg-background-secondary peer-checked:border-text-primary peer-checked:bg-background-secondary peer-focus-visible:ring-2">
                    <span
                      aria-hidden
                      className={cn(
                        'grid size-4 shrink-0 place-items-center rounded-full border border-border-primary',
                        selected === option && 'bg-background-inverse text-text-inverse'
                      )}
                    >
                      {selected === option && <Check className="size-3" />}
                    </span>
                    <span dir="auto" className="min-w-0 flex-1 basis-32 [overflow-wrap:anywhere]">
                      {escapeBidiControls(option)}
                    </span>
                    {index === 0 && (
                      <span className="rounded-full bg-emerald-500/10 px-2 py-0.5 text-xs text-emerald-700 dark:text-emerald-300">
                        {intl.formatMessage(questionLabels.recommended)}
                      </span>
                    )}
                  </span>
                </label>
              ))}
            </fieldset>
          )}
          <textarea
            className="block w-full resize-y rounded-xl border border-border-primary bg-transparent px-3 py-2 text-sm focus-visible:ring-2"
            rows={hasOptions ? 1 : 2}
            aria-label={intl.formatMessage(questionLabels.answer)}
            placeholder={intl.formatMessage(
              hasOptions ? questionLabels.custom : questionLabels.answer
            )}
            disabled={disabled}
            value={custom}
            onFocus={() => {
              if (custom.trim()) setSelected(undefined);
            }}
            onChange={(event) => {
              setCustom(event.target.value);
              setSelected(undefined);
            }}
            onKeyDown={(event) => {
              if (
                event.key === 'Enter' &&
                (event.metaKey || event.ctrlKey) &&
                !event.nativeEvent.isComposing
              ) {
                event.preventDefault();
                event.currentTarget.form?.requestSubmit();
              }
            }}
          />
          {error && (
            <p role="alert" className="text-xs text-red-700 dark:text-red-300">
              {error}
            </p>
          )}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button
              size="sm"
              type="button"
              variant="ghost"
              disabled={disabled}
              onClick={() => submit({})}
            >
              {intl.formatMessage(questionLabels.skip)}
            </Button>
            <Button size="sm" type="submit" disabled={disabled || !answer}>
              <Send />
              {intl.formatMessage(questionLabels.send)}
            </Button>
          </div>
        </form>
      )}
      {question.workerId && <AgentLink workerId={question.workerId} />}
    </section>
  );
}
