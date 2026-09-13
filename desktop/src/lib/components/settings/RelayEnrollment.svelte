<script lang="ts">
  import { modeText } from "$lib/i18n/sync-mode";
  import { onMount } from 'svelte';
  import { effectiveLocale } from '$lib/i18n';
  import { enrollmentText } from '$lib/i18n/enrollment';
  import { createEnrollmentStore } from '$lib/stores/enrollment';
  import { loadInvitationQr } from '$lib/api/enrollment';
  export let changed: () => void = () => {};
  export let allowCreate = false;
  const store = createEnrollmentStore();
  let input = '', time = Date.now(), notified = false, copied = false;
  let qr:string[]=[],qrPage=0,qrBusy=false,qrError=false,alive=true;
  $: if(phase!=='waiting' || expired)qr=[];
  async function showQr(){
    qrBusy=true;qrError=false;
    try{const value=await loadInvitationQr();if(alive && phase==='waiting' && value.expiresAt>Date.now()){qr=value.images;qrPage=0;}}
    catch{qrError=true;}finally{qrBusy=false;}
  }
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
    return () => { alive=false;clearInterval(timer); input = '';qr=[]; };
  });
  async function join() { const value = input; input = ''; notified = false; await store.run('join', value); }
  async function copy() { await store.run('copy'); copied = !$store.error; }
</script>

<section class="enrollment" aria-label={label('title')}>
  <h4>{label('title')}</h4><p>{label('notice')}</p>
  {#if !phase}
    <button class="primary" type="button" disabled={$store.busy || !allowCreate} on:click={() => store.run('create')}>{label('create')}</button>
    {#if !allowCreate}<p>{label('invalidInput')}</p>{/if}
    <label><span>{label('input')}</span><textarea rows="2" maxlength="12000" bind:value={input} spellcheck="false" autocomplete="off" disabled={$store.busy}></textarea></label>
    <button class="primary" type="button" disabled={$store.busy || !input.trim()} on:click={join}>{label('join')}</button>
  {:else}
    <p role="status">{label(phase)}</p>
    {#if $store.view.code}<div class="code" aria-label="Confirmation code">{$store.view.code}</div>{/if}
    {#if !['joined', 'delivered'].includes(phase)}<p>{label('expires')}：{Math.max(0, Math.ceil(($store.view.expiresAt-time)/1000))} s</p>{/if}
    <div class="actions">
      {#if phase === 'waiting'}<button type="button" disabled={$store.busy || expired} on:click={copy}>{label(copied ? 'copied' : 'copy')}</button>{/if}
      {#if phase === 'waiting'}<button type="button" disabled={$store.busy || expired || qrBusy} on:click={showQr}>{modeText($effectiveLocale,'qr')}</button>{/if}
      {#if ['review', 'approve'].includes(phase)}<button disabled={$store.busy || expired} on:click={() => store.run('confirm')}>{label(phase === 'review' ? 'request' : 'confirm')}</button>{/if}
      {#if ['waiting', 'receiving'].includes(phase)}<button disabled={$store.busy || expired} on:click={() => store.run('poll')}>{label('refresh')}</button>{/if}
      <button disabled={$store.busy} on:click={() => store.run('cancel')}>{label('cancel')}</button>
    </div>
    {#if qr.length && !expired && phase==='waiting'}
      <div class="invitation-qr">
        <img src={qr[qrPage]} alt={modeText($effectiveLocale,'qrAlt')} />
        <div class="actions"><button disabled={qrPage===0} on:click={()=>qrPage--}>←</button><span>{qrPage+1} / {qr.length}</span><button disabled={qrPage===qr.length-1} on:click={()=>qrPage++}>→</button><button on:click={()=>qr=[]}>{modeText($effectiveLocale,'hide')}</button></div>
        <p>{modeText($effectiveLocale,'qrHint')}</p>
      </div>
    {/if}
    {#if qrError}<p role="alert">{modeText($effectiveLocale,'qrError')}</p>{/if}
  {/if}
  {#if expired && !['joined', 'delivered'].includes(phase)}<p role="alert">{label('expired')}</p>
  {:else if $store.error}<p role="alert">{label($store.error)}</p>{/if}
</section>
<style>
  .enrollment { margin-top: 16px; padding:20px; border-radius:24px;background:var(--card);border: 1px solid var(--line); }
  button{border:0;border-radius:999px;padding:10px 16px;background:var(--control);color:var(--text);cursor:pointer}button:disabled{opacity:.45;cursor:default}.invitation-qr{margin-top:16px;text-align:center}.invitation-qr img{display:block;width:100%;max-width:640px;aspect-ratio:1;margin:auto;background:white;image-rendering:pixelated}.invitation-qr .actions{align-items:center;justify-content:center}
  h4 { margin: 0 0 10px; font-size: 16px; font-weight: 600; }
  p { margin: 8px 0 14px; font-size: 12px; font-weight: 400; line-height: 1.65; color: var(--muted); }
  button { font: inherit; font-size: 13px; min-height: 38px; }
  button.primary { background: var(--primary); color: #342b17; }
  label { display: grid; gap: 8px; margin: 18px 0 10px; font-size: 13px; font-weight: 400; }
  textarea { width: 100%; min-width: 0; min-height: 84px; max-height: 200px; resize: vertical; box-sizing: border-box; padding: 12px 14px; border: 1px solid var(--line); border-radius: 14px; background: var(--control); color: var(--text); font: inherit; font-size: 13px; line-height: 1.6; overflow-wrap: anywhere; }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; } .code { font-size: 28px; font-weight: 700; letter-spacing: .2em; font-variant-numeric: tabular-nums; }
</style>
