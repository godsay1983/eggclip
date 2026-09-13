import { writable } from 'svelte/store';
import { relayApi, type RelayConfig, type RelayCredentials, type RelayView } from '$lib/api/relay';
export type RelayStatus = 'idle' | 'saved' | 'tested' | 'disabled' | 'storage' | 'credentials' | 'invalidInput' | 'stale' | 'cleanup' | 'network' | 'unauthorized' | 'timeout';
export interface RelayState { view: RelayView | null; busy: boolean; status: RelayStatus }

export function createRelayStore(api = relayApi) {
  let current: RelayState = { view: null, busy: false, status: 'idle' };
  const state = writable(current);
  function update(value: RelayState) { current = value; state.set(value); }
  async function run(action: () => Promise<RelayView | void>, success: RelayStatus) {
    if (current.busy) return;
    update({ ...current, busy: true, status: 'idle' });
    try {
      const view = await action();
      update({ view: view ?? current.view, busy: false, status: success });
    } catch (error) {
      const known = ['credentials', 'invalidInput', 'stale', 'cleanup', 'unauthorized', 'timeout', 'storage'];
      const status = typeof error === 'string' && known.includes(error) ? error as RelayStatus : 'network';
      update({ ...current, busy: false, status });
    }
  }
  return {
    subscribe: state.subscribe,
    load: () => run(api.load, 'idle'),
    save: (config: RelayConfig, input: RelayCredentials | null, enabled: boolean) => current.view === null ? Promise.resolve() :
      run(() => api.save(current.view!.generation, config, input, enabled), 'saved'),
    disable: () => current.view === null ? Promise.resolve() : run(() => api.disable(current.view!.generation), 'disabled'),
    test: () => current.view === null ? Promise.resolve() : run(() => api.test(current.view!.generation), 'tested'),
  };
}
