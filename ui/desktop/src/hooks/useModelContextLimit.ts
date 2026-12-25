import { useEffect, useState } from 'react';
import { acpListProviderModels } from '../acp/providers';
import { getPredefinedModelsFromEnv } from '../components/settings/models/predefinedModelsUtils';
import { fetchCanonicalModelInfo } from '../utils/canonical';

async function resolveLimit(provider: string, model: string) {
  const predefined = getPredefinedModelsFromEnv().find(
    (entry) => entry.name === model && entry.provider === provider
  );
  if (predefined?.context_limit && predefined.context_limit > 0) return predefined.context_limit;
  const inventory = await acpListProviderModels(provider).catch(() => []);
  const reported = inventory.find((entry) => entry.id === model)?.contextLimit;
  if (reported && reported > 0) return reported;
  return (await fetchCanonicalModelInfo(provider, model))?.contextLimit;
}

// Only for previews before a session is loaded. A running session reports its own limit.
export function useModelContextLimit(provider: string | null, model: string | null) {
  const [resolved, setResolved] = useState<{ provider: string; model: string; limit: number }>();
  useEffect(() => {
    if (!provider || !model) return;
    let disposed = false;
    resolveLimit(provider, model).then(
      (limit) => {
        if (!disposed && limit && limit > 0) setResolved({ provider, model, limit });
      },
      () => {
        if (!disposed) setResolved(undefined);
      }
    );
    return () => {
      disposed = true;
    };
  }, [model, provider]);
  if (!resolved || resolved.model !== model || resolved.provider !== provider) return;
  return resolved.limit;
}
