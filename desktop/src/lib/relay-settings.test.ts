import { describe, expect, it } from 'vitest';
import { get } from 'svelte/store';
import { createRelayStore } from './stores/relay';
import type { RelayView, RelayConfig } from './api/relay';

const config: RelayConfig = { schemaVersion: 1, endpoint: 'https://s3.example.com', region: 'us-east-1', bucket: 'clip-test', prefix: 'eggclip/', pathStyle: true };
const view: RelayView = { generation: 4, config, enabled: true, credentialsConfigured: true };

describe('desktop relay settings store', () => {
  it('does not save defaults when initial load fails', async () => {
    let saved = 0;
    const store = createRelayStore({ load: async () => { throw 'storage'; }, save: async () => { saved++; return view; },
      test: async () => {}, disable: async () => view });
    await store.load(); await store.save(config, null, true);
    expect(get(store)).toEqual({ view: null, busy: false, status: 'storage' }); expect(saved).toBe(0);
  });
  it('retains saved state on failure, never exposes native errors or credentials', async () => {
    const store = createRelayStore({ load: async () => view, save: async () => { throw 'credentials'; },
      test: async () => { throw { message: 'sensitive diagnostic' }; }, disable: async () => ({ ...view, generation: 5, enabled: false }) });
    await store.load(); await store.save(config, { accessKey: 'synthetic', secretKey: 'synthetic' }, true);
    expect(get(store)).toMatchObject({ view, status: 'credentials' });
    expect(JSON.stringify(get(store))).not.toContain('synthetic');
    await store.test(); expect(get(store).status).toBe('network');
    await store.disable(); expect(get(store).view).toMatchObject({ enabled: false, credentialsConfigured: true, generation: 5 });
  });
  it('serializes actions and sends the current generation', async () => {
    let finish!: () => void, calls = 0;
    const store = createRelayStore({ load: async () => view, save: async () => view, disable: async () => { calls++; return view; },
      test: async (generation) => { expect(generation).toBe(4); await new Promise<void>((resolve) => { finish = resolve; }); } });
    await store.load(); const pending = store.test(); await store.disable();
    expect(calls).toBe(0); expect(get(store).busy).toBe(true);
    finish(); await pending; expect(get(store).status).toBe('tested');
  });
});
