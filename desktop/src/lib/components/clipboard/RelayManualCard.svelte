<script lang="ts">
  import { onMount } from 'svelte';
  import { effectiveLocale } from '$lib/i18n';
  import { relayManualText } from '$lib/i18n/relay-manual';
  import { createRelayManualStore } from '$lib/stores/relay-manual';
  import { listenRelayUpdates,listenRelayUploads } from '$lib/api/relay-manual';
  const store=createRelayManualStore();
  let removing:{deviceId:string;spaceId:string;keyVersion:number}|null=null;
  $: canManage=$store.view.members?.some(member=>member.local&&member.owner)??false;
  $: label=(key:string)=>relayManualText($effectiveLocale,key);
  onMount(()=>{
    let disposed=false;let off:(()=>void)|undefined;let offUploads:(()=>void)|undefined;
    void listenRelayUploads(()=>{void store.uploaded();}).then(unlisten=>{
      if(disposed)unlisten();else offUploads=unlisten;
    }).catch(()=>{});
    void listenRelayUpdates(status=>store.background(status)).then(unlisten=>{
      if(disposed)unlisten();else off=unlisten;
    }).catch(()=>{});
    void store.run('status');
    return ()=>{disposed=true;off?.();offUploads?.();store.dispose();};
  });
</script>
<details class="relay-manual">
  <summary>{label('title')}</summary>
  <p class="metadata">{label('notice')}</p>
  <div class="actions">
    <button disabled={$store.busy||!$store.view.configured} on:click={()=>store.run('send')}>{label('send')}</button>
    <button disabled={$store.busy||!$store.view.configured} on:click={()=>store.run('sync')}>{label('sync')}</button>
    <button disabled={$store.busy} on:click={()=>store.run('status')}>{label('refresh')}</button>
  </div>
  <p role="status" class="metadata">{label($store.view.status)} {#if $store.busy}{label('busy')}{/if}</p>
  <p class="metadata">{label('pending')}: {$store.view.pending} · {label('received')}: {$store.view.received.length}</p>
  {#if $store.view.members?.length}
    <details class="member-list">
      <summary>{label('members')} · {$store.view.members.length}/5</summary>
      {#each $store.view.members as member (member.deviceId)}
        <div class="member-row">
          <p class="metadata">{label(member.local?'thisDevice':member.owner?'spaceOwner':'member')} · #{member.deviceId.slice(-8)}</p>
          {#if canManage&&!member.local&&$store.view.spaceId&&$store.view.keyVersion}
            <button disabled={$store.busy} on:click={()=>removing={deviceId:member.deviceId,spaceId:$store.view.spaceId!,keyVersion:$store.view.keyVersion!}}>{label('remove')}</button>
          {/if}
        </div>
      {/each}
      {#if removing}
        <section class="remove-confirm" aria-label={label('remove')}>
          <strong>{label('remove')} · #{removing.deviceId.slice(-8)}</strong>
          <p class="metadata">{label('removeWarning')}</p>
          <div class="actions">
            <button disabled={$store.busy} on:click={()=>removing=null}>{label('cancel')}</button>
            <button disabled={$store.busy} on:click={()=>{const target=removing;if(target){removing=null;void store.remove(target.deviceId,target.spaceId,target.keyVersion);}}}>{label('confirmRemove')}</button>
          </div>
        </section>
      {/if}
      <p class="metadata">{label('memberNotice')}</p>
    </details>
  {/if}
  {#each $store.view.received as item (item.id)}
    <article>
      <p class="metadata">{label(item.direction==='sent'?'localSent':'remoteReceived')} · {label('record_'+item.delivery)}</p>
      <div class="receipt-heading"><time>{new Date(item.createdAt).toLocaleString($effectiveLocale)}</time><button disabled={$store.busy} on:click={()=>store.copy(item.id)}>{label('copy')}</button></div>
      <pre>{item.text.length>1200?item.text.slice(0,1200)+'…':item.text}</pre>
    </article>
  {:else}<p class="metadata">{label('empty')}</p>{/each}
</details>
<style>
  .relay-manual{border:1px solid var(--border-color,#8883);border-radius:18px;padding:16px;min-width:0;}
  summary{cursor:pointer;font-size:14px;font-weight:600;}
  .actions{display:flex;gap:8px;flex-wrap:wrap;}
  .metadata{font-size:12px;line-height:1.6;}
  article{border-top:1px solid #8883;padding:12px 0;}
  .member-list{margin:12px 0;padding:10px 12px;border:1px solid var(--border-color,#8883);border-radius:12px;}
  .receipt-heading{display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:11px;}
  .member-row{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;}
  .member-row button{font-size:12px;}
  .remove-confirm{padding:12px;border:1px solid var(--border-color,#8883);border-radius:12px;font-size:13px;}
  pre{white-space:pre-wrap;overflow-wrap:anywhere;max-height:180px;overflow:auto;font-family:inherit;font-size:13px;}
</style>
