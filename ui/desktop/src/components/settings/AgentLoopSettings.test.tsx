import { render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { IntlTestWrapper } from '../../i18n/test-utils';
import AgentLoopSettings from './AgentLoopSettings';

const read = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
const defaults = vi.hoisted(() => ({ currentProvider: 'local', currentModel: 'small' }));
const inventory = vi.hoisted(() => vi.fn().mockResolvedValue([]));
const predefined = vi.hoisted(() => vi.fn().mockReturnValue([]));
vi.mock('../../acp/providers', () => ({ acpListProviderModels: inventory }));
vi.mock('../ConfigContext', () => ({ useConfig: () => ({ read }) }));
vi.mock('../ModelAndProviderContext', () => ({ useModelAndProvider: () => defaults }));
vi.mock('./models/predefinedModelsUtils', () => ({ getPredefinedModelsFromEnv: predefined }));
vi.mock('../../utils/canonical', () => ({
  fetchCanonicalModelInfo: async (_provider: string, model: string) => ({
    contextLimit: model === 'small' ? 8192 : 512000,
  }),
}));

describe('Automatic context compaction', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    defaults.currentProvider = 'local';
    defaults.currentModel = 'small';
  });

  it('prefers the exact provider model ID when the catalog reports a different capacity', async () => {
    defaults.currentProvider = 'openrouter';
    defaults.currentModel = 'vendor/model';
    inventory.mockResolvedValueOnce([
      { id: 'model', contextLimit: 32000 },
      { id: 'vendor/model', contextLimit: 131072 },
    ]);
    render(<AgentLoopSettings />, { wrapper: IntlTestWrapper });
    expect(await screen.findByText('131,072 tokens')).toBeInTheDocument();
    expect(inventory).toHaveBeenCalledWith('openrouter');
  });

  it('falls back to the catalog if the provider inventory fails', async () => {
    inventory.mockRejectedValueOnce(new Error('Provider unavailable'));
    render(<AgentLoopSettings />, { wrapper: IntlTestWrapper });
    expect(await screen.findByText('8,192 tokens')).toBeInTheDocument();
  });

  it('respects a configured override for the selected provider and model', async () => {
    predefined.mockReturnValueOnce([{ name: 'small', provider: 'local', context_limit: 4096 }]);
    render(<AgentLoopSettings />, { wrapper: IntlTestWrapper });
    expect(await screen.findByText('4,096 tokens')).toBeInTheDocument();
    expect(inventory).not.toHaveBeenCalled();
  });

  it('shows the selected model capacity and does not read manual compaction settings', async () => {
    const { rerender } = render(<AgentLoopSettings />, { wrapper: IntlTestWrapper });
    expect(await screen.findByText('8,192 tokens')).toBeInTheDocument();
    expect(screen.getByText(/Automatically summarizes/)).toBeInTheDocument();
    expect(screen.queryByLabelText('Threshold %')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Token limit')).not.toBeInTheDocument();
    expect(read).not.toHaveBeenCalledWith(expect.stringMatching(/^GOOSE_AUTO_COMPACT_/), false);
    defaults.currentModel = 'large';
    rerender(<AgentLoopSettings />);
    expect(await screen.findByText('512,000 tokens')).toBeInTheDocument();
    expect(screen.queryByText('8,192 tokens')).not.toBeInTheDocument();
  });
});
