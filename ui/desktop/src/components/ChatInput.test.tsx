import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { IntlTestWrapper } from '../i18n/test-utils';
import { toastError } from '../toasts';
import { ChatState } from '../types/chatState';
import type { InterruptedRun } from '../types/session';
import { compressImageDataUrl } from '../utils/conversionUtils';
import ChatInput from './ChatInput';
import { TooltipProvider } from './ui/Tooltip';

vi.mock('./ModelAndProviderContext', () => ({
  useModelAndProvider: () => ({ getCurrentModelAndProvider: async () => ({}) }),
}));
vi.mock('../hooks/useAudioRecorder', () => ({
  useAudioRecorder: () => ({ isRecording: false, isTranscribing: false }),
}));
vi.mock('./settings/models/bottom_bar/ModelsBottomBar', () => ({ default: () => null }));
vi.mock('./bottom_menu/DirSwitcher', () => ({ DirSwitcher: () => null }));
vi.mock('./GitBranchIndicator', () => ({ GitBranchIndicator: () => null }));
vi.mock('./bottom_menu/BottomMenuExtensionSelection', () => ({
  BottomMenuExtensionSelection: () => null,
}));
vi.mock('../toasts', () => ({ toastError: vi.fn() }));
vi.mock('../utils/conversionUtils', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../utils/conversionUtils')>()),
  compressImageDataUrl: vi.fn(async (dataUrl: string) => dataUrl),
}));

const report = new File(['report'], 'report.pdf', { type: 'application/pdf' });
const notes = new File(['notes'], 'notes.txt', { type: 'text/plain' });
const image = (name: string) => new File([name], name, { type: 'image/png' });

function renderComposer(externalBackend = false, hasActiveRun = false) {
  vi.stubGlobal('appConfig', {
    get: (key: string) => (key === 'GOOSE_EXTERNAL_BACKEND' ? externalBackend : undefined),
  });
  const handleSubmit = vi.fn();
  const draftRef = { current: 'Compare these files' };
  const user = userEvent.setup();
  const composer = (active: boolean, interruptedRun?: InterruptedRun) => (
    <IntlTestWrapper>
      <TooltipProvider>
        <ChatInput
          sessionId={null}
          chatState={ChatState.Idle}
          hasActiveRun={active}
          interruptedRun={interruptedRun}
          handleSubmit={handleSubmit}
          draftRef={draftRef}
          setView={vi.fn()}
          workingDir="/workspace"
          onWorkingDirChange={vi.fn()}
        />
      </TooltipProvider>
    </IntlTestWrapper>
  );
  const { container, rerender } = render(composer(hasActiveRun));
  const picker = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  return {
    user,
    picker,
    handleSubmit,
    draftRef,
    finishRun: (run?: InterruptedRun) => rerender(composer(false, run)),
  };
}

describe('ChatInput attachment picker', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.stubGlobal(
      'ResizeObserver',
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      }
    );
    window.electron.getPathForFile = vi.fn((file) => `/workspace/${file.name}`);
  });

  afterEach(() => vi.unstubAllGlobals());

  it('explains a confirmed remote memory failure and prepares a reviewable draft without resubmitting', async () => {
    const handleSubmit = vi.fn();
    const user = userEvent.setup();
    vi.stubGlobal('appConfig', {
      get: (key: string) =>
        key === 'GOOSE_EXTERNAL_BACKEND_URL'
          ? 'https://user:secret@worker.local:4000/path?token=private'
          : undefined,
    });
    render(
      <IntlTestWrapper>
        <TooltipProvider>
          <ChatInput
            sessionId="remote"
            chatState={ChatState.Idle}
            hasActiveRun={false}
            handleSubmit={handleSubmit}
            setView={vi.fn()}
            workingDir="/tmp"
            onWorkingDirChange={vi.fn()}
            interruptedRun={{ reason: 'out_of_memory', runId: 'run', startedAt: 123 }}
          />
        </TooltipProvider>
      </IntlTestWrapper>
    );
    const warning = screen.getByRole('alert');
    expect(warning).toHaveTextContent('The server ran out of memory.');
    expect(warning).toHaveTextContent('worker.local');
    expect(warning).not.toHaveTextContent(/secret|private/);
    await user.click(screen.getByRole('button', { name: 'Draft continuation' }));
    expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toContain(
      'Continue only unfinished work'
    );
    expect(screen.queryByRole('button', { name: 'Draft continuation' })).not.toBeInTheDocument();
    expect(handleSubmit).not.toHaveBeenCalled();
    await user.click(screen.getByRole('button', { name: 'Send' }));
    expect(handleSubmit).toHaveBeenCalledOnce();
  });

  it('pauses queued work on a server restart and preserves drafts without inferring OOM', async () => {
    const { user, handleSubmit, finishRun } = renderComposer(true, true);
    await user.click(screen.getByRole('textbox'));
    await user.keyboard('{Enter}');
    await user.type(screen.getByRole('textbox'), 'Do not overwrite this draft');
    finishRun({ runId: 'remote', startedAt: 123, reason: 'server_restarted' });
    expect(screen.getByRole('alert')).toHaveTextContent('The server restarted.');
    expect(screen.getByRole('alert')).not.toHaveTextContent('memory');
    expect(screen.getByRole('textbox')).toHaveValue('Do not overwrite this draft');
    expect(screen.queryByRole('button', { name: 'Draft continuation' })).not.toBeInTheDocument();
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  it('adds every file in a mixed selection and preserves the draft', async () => {
    const { user, picker, handleSubmit, draftRef } = renderComposer();

    expect(picker.multiple).toBe(true);
    await user.upload(picker, [report, image('chart.png'), notes, image('diagram.png')]);

    const expectedText = 'Compare these files /workspace/report.pdf /workspace/notes.txt';
    expect(screen.getByRole('textbox')).toHaveValue(expectedText);
    expect(draftRef.current).toBe(expectedText);
    await waitFor(() => {
      expect(screen.getAllByRole('img', { name: /^Pasted image/ })).toHaveLength(2);
    });
    expect(picker).toHaveValue('');
    await user.click(screen.getByRole('button', { name: 'Send' }));
    expect(handleSubmit).toHaveBeenCalledWith({
      msg: expectedText,
      images: [
        { mimeType: 'image/png', data: window.btoa('chart.png') },
        { mimeType: 'image/png', data: window.btoa('diagram.png') },
      ],
    });
  });

  it.each([false, true])(
    'keeps a mixed selection intact on Enter during compression (active run: %s)',
    async (active) => {
      let finishCompression!: () => void;
      vi.mocked(compressImageDataUrl).mockImplementationOnce(
        (url) =>
          new Promise((resolve) => {
            finishCompression = () => resolve(url);
          })
      );
      const { user, picker, handleSubmit, finishRun } = renderComposer(false, active);
      await user.upload(picker, [report, image('chart.png')]);
      await waitFor(() => expect(compressImageDataUrl).toHaveBeenCalledOnce());
      const input = screen.getByRole('textbox');
      await user.click(input);
      await user.keyboard('{Enter}');

      const msg = 'Compare these files /workspace/report.pdf';
      expect(handleSubmit).not.toHaveBeenCalled();
      expect(input).toHaveValue(msg);

      finishCompression();
      await screen.findByRole('img', { name: /^Pasted image/ });
      await user.keyboard('{Enter}');
      if (active) {
        expect(handleSubmit).not.toHaveBeenCalled();
        finishRun();
      }
      await waitFor(() =>
        expect(handleSubmit).toHaveBeenCalledWith({
          msg,
          images: [{ mimeType: 'image/png', data: window.btoa('chart.png') }],
        })
      );
      expect(handleSubmit).toHaveBeenCalledOnce();
    }
  );

  it('fills only the remaining image slots and keeps documents in an oversized selection', async () => {
    const { user, picker } = renderComposer();
    await user.upload(
      picker,
      Array.from({ length: 9 }, (_, index) => image(`existing-${index}.png`))
    );
    await user.upload(picker, [
      image('accepted.png'),
      image('extra.png'),
      report,
      image('last.png'),
    ]);

    expect(screen.getByRole('textbox')).toHaveValue('Compare these files /workspace/report.pdf');
    await waitFor(() => {
      expect(screen.getAllByRole('img', { name: /^Pasted image/ })).toHaveLength(10);
    });
    expect(compressImageDataUrl).toHaveBeenCalledTimes(10);
    expect(toastError).toHaveBeenCalledOnce();
    expect(toastError).toHaveBeenCalledWith({
      title: 'Maximum 10 images per message',
      msg: 'extra.png, last.png',
    });
  });

  it('keeps images and reports every rejected document with an external backend', async () => {
    const { user, picker } = renderComposer(true);

    await user.upload(picker, [report, image('chart.png'), notes]);

    expect(screen.getByRole('textbox')).toHaveValue('Compare these files');
    expect(await screen.findByRole('img', { name: /^Pasted image/ })).toBeInTheDocument();
    expect(window.electron.getPathForFile).not.toHaveBeenCalled();
    expect(toastError).toHaveBeenCalledOnce();
    expect(toastError).toHaveBeenCalledWith({
      title: 'Only images can be attached when connected to an external backend',
      msg: 'report.pdf, notes.txt',
    });
  });

  it('keeps usable files when another attachment fails', async () => {
    vi.mocked(window.electron.getPathForFile).mockReturnValueOnce('');
    vi.mocked(compressImageDataUrl).mockRejectedValueOnce(new Error('Invalid image'));
    const { user, picker, handleSubmit } = renderComposer();

    await user.upload(picker, [report, image('broken.png'), notes]);

    expect(screen.getByRole('textbox')).toHaveValue('Compare these files /workspace/notes.txt');
    await waitFor(() => expect(screen.getByRole('button', { name: 'Send' })).toBeEnabled());
    expect(toastError).toHaveBeenCalledWith({
      title: 'Could not get the local path for these files',
      msg: 'report.pdf',
    });
    expect(toastError).toHaveBeenCalledWith({
      title: 'Failed to read image file',
      msg: 'broken.png',
    });
    await user.click(screen.getByRole('button', { name: 'Send' }));
    expect(handleSubmit).toHaveBeenCalledWith({
      msg: 'Compare these files /workspace/notes.txt',
      images: [],
    });
  });
});
