import { writable } from 'svelte/store';
import { enrollmentApi, type EnrollmentAction, type EnrollmentView } from '$lib/api/enrollment';
const initial: EnrollmentView = { phase: '', code: '', expiresAt: 0 };
export function createEnrollmentStore(api = enrollmentApi) {
  let busy = false, view = initial;
  const state = writable({ view, busy, error: '' });
  return { subscribe: state.subscribe, async run(action: EnrollmentAction, input?: string) {
    if (busy) return;
    busy = true; state.set({ view, busy, error: '' });
    try { view = await api(action, input); state.set({ view, busy: false, error: '' }); }
    catch (error) {
      const known = ['expired', 'stale', 'credentials', 'spaceKey', 'identity', 'invalid', 'invalidInput', 'coordinatorOnly', 'capacity', 'storage', 'busy'];
      state.set({ view, busy: false, error: typeof error === 'string' && known.includes(error) ? error : 'network' });
    } finally { busy = false; }
  } };
}
