<script lang="ts">
  import { onMount } from 'svelte';
  import { effectiveLocale } from '$lib/i18n';
  import { enrollmentText } from '$lib/i18n/enrollment';
  import { createEnrollmentStore } from '$lib/stores/enrollment';
  export let changed: () => void = () => {};
  export let allowCreate = false;
  const store = createEnrollmentStore();
  let input = '', time = Date.now(), notified = false, copied = false;
  $: label = (key: string) => enrollmentText($effectiveLocale, key);
  $: phase = $store.view.phase;
  $: if (!phase) copied = false;
  $: expired = $store.view.expiresAt > 0 && time >= $store.view.expiresAt;
  $: if (phase === 'joined' && !notified) { notified = true; changed(); }
  onMount(() => {
    void store.run('status');
    const timer = setInterval(() => {
      time = Date.now();
      if (!document.hidden && !expired && ['waiting', 'receiving'].includes(phase)) void store.run('poll');
    }, 3000);
    return () => { clearInterval(timer); input = ''; };
  });
  async function join() { const value = input; input = ''; notified = false; await store.run('join', value); }
  async function copy() { await store.run('copy'); copied = !$store.error; }
</script>

<section class="enrollment" aria-label={label('title')}>
  <h4>{label('title')}</h4><p>{label('notice')}</p>
  {#if !phase}
    <button type="button" disabled={$store.busy || !allowCreate} on:click={() => store.run('create')}>{label('create')}</button>
    {#if !allowCreate}<p>{label('invalidInput')}</p>{/if}
    <label><span>{label('input')}</span><textarea rows="2" maxlength="12000" bind:value={input} spellcheck="false" autocomplete="off" disabled={$store.busy}></textarea></label>
    <button type="button" disabled={$store.busy || !input.trim()} on:click={join}>{label('join')}</button>
  {:else}
    <p role="status">{label(phase)}</p>
    {#if $store.view.code}<div class="code" aria-label="Confirmation code">{$store.view.code}</div>{/if}
    {#if !['joined', 'delivered'].includes(phase)}<p>{label('expires')}：{Math.max(0, Math.ceil(($store.view.expiresAt-time)/1000))} s</p>{/if}
    <div class="actions">
      {#if phase === 'waiting'}<button type="button" disabled={$store.busy || expired} on:click={copy}>{label(copied ? 'copied' : 'copy')}</button>{/if}
      {#if ['review', 'approve'].includes(phase)}<button disabled={$store.busy || expired} on:click={() => store.run('confirm')}>{label(phase === 'review' ? 'request' : 'confirm')}</button>{/if}
      {#if ['waiting', 'receiving'].includes(phase)}<button disabled={$store.busy || expired} on:click={() => store.run('poll')}>{label('refresh')}</button>{/if}
      <button disabled={$store.busy} on:click={() => store.run('cancel')}>{label('cancel')}</button>
    </div>
  {/if}
  {#if expired && !['joined', 'delivered'].includes(phase)}<p role="alert">{label('expired')}</p>
  {:else if $store.error}<p role="alert">{label($store.error)}</p>{/if}
</section>
<style>
  .enrollment { margin-top: 20px; padding-top: 16px; border-top: 1px solid var(--border-color, #8883); }
  h4 { margin: 0 0 8px; } p { font-size: 12px; line-height: 1.6; opacity: .8; }
  label { display: grid; gap: 6px; margin: 14px 0 8px; font-size: 12px; }
  textarea { width: 100%; min-width: 0; resize: vertical; box-sizing: border-box; font-size: 12px; }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; } .code { font-size: 28px; font-weight: 700; letter-spacing: .2em; font-variant-numeric: tabular-nums; }
</style>
