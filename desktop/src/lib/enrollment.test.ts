import { describe, it, expect } from 'vitest';
import { get } from 'svelte/store';
import { createEnrollmentStore } from './stores/enrollment';
import { enrollmentText } from './i18n/enrollment';
describe('S3 enrollment UI boundary', () => {
  it('serializes actions and does not retain pasted invitations or native diagnostics', async () => {
    let finish!: () => void; let calls = 0;
    const store = createEnrollmentStore(async (action, input) => {
      calls++; expect(action).toBe('join'); expect(input).toBe('synthetic-private-invitation');
      await new Promise<void>(resolve => { finish = resolve; });
      throw { message: 'secret SDK details' };
    });
    const pending = store.run('join', 'synthetic-private-invitation'); await store.run('create');
    expect(calls).toBe(1); expect(JSON.stringify(get(store))).not.toContain('invitation');
    finish(); await pending; expect(get(store).error).toBe('network');
    expect(JSON.stringify(get(store))).not.toContain('secret');
  });
  it('keeps the current attempt visible on retryable failure and handles cancel', async () => {
    const store = createEnrollmentStore(async action => {
      if (action === 'confirm') throw 'stale';
      return action === 'cancel' ? { phase: '', code: '', expiresAt: 0 } : { phase: 'approve', code: '123456', expiresAt: 999 };
    });
    await store.run('poll'); await store.run('confirm');
    expect(get(store)).toMatchObject({ error: 'stale', view: { phase: 'approve', code: '123456' } });
    await store.run('cancel'); expect(get(store).view.code).toBe('');
  });
  it('provides separate bilingual status and error text', () => {
    for (const key of ['title','waiting','review','receiving','approve','delivered','joined','expired','stale','coordinatorOnly','capacity']) {
      expect(enrollmentText('zh-CN',key)).not.toBe(enrollmentText('en-US',key));
    }
  });
  it('shows member capacity distinctly instead of reporting a network failure',async()=>{
    const store=createEnrollmentStore(async()=>{throw 'capacity';});
    await store.run('confirm');expect(get(store).error).toBe('capacity');
    expect(enrollmentText('zh-CN',get(store).error)).toContain('5 台设备');
  });
});
