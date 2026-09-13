<script lang="ts">
  import { onMount } from 'svelte';
  import { effectiveLocale, text } from '$lib/i18n';
  import { createRelayStore } from '$lib/stores/relay';
  import RelayEnrollment from './RelayEnrollment.svelte';
  const store = createRelayStore();
  let endpoint = '', region = '', bucket = '', prefix = 'eggclip/';
  let pathStyle = true, enabled = false, accessKey = '', secretKey = '';
  let revision = -1;
  $: if ($store.view && revision !== $store.view.generation) {
    revision = $store.view.generation;
    const config = $store.view.config;
    endpoint = config?.endpoint ?? ''; region = config?.region ?? ''; bucket = config?.bucket ?? '';
    prefix = config?.prefix ?? 'eggclip/'; pathStyle = config?.pathStyle ?? true; enabled = $store.view.enabled;
    accessKey = ''; secretKey = '';
  }
  $: dirty = $store.view !== null && (endpoint !== ($store.view.config?.endpoint ?? '') || region !== ($store.view.config?.region ?? '') ||
    bucket !== ($store.view.config?.bucket ?? '') || prefix !== ($store.view.config?.prefix ?? 'eggclip/') ||
    pathStyle !== ($store.view.config?.pathStyle ?? true) || enabled !== $store.view.enabled || accessKey !== '' || secretKey !== '');
  onMount(() => { void store.load(); });
  async function save() {
    await store.save({ schemaVersion: 1, endpoint: endpoint.trim(), region: region.trim(), bucket: bucket.trim(), prefix: prefix.trim(), pathStyle },
      accessKey || secretKey ? { accessKey: accessKey.trim(), secretKey } : null, enabled);
    accessKey = ''; secretKey = '';
  }
</script>

<details class="relay-settings">
  <summary>{text($effectiveLocale, 'relay.title')}</summary>
  <p class="metadata">{text($effectiveLocale, 'relay.notice')}</p>
  <form on:submit|preventDefault={save}>
    <fieldset disabled={$store.busy || $store.view === null}>
      <label>{text($effectiveLocale, 'relay.endpoint')}<input type="url" required bind:value={endpoint} placeholder="https://s3.example.com" autocomplete="off" /></label>
      <div class="relay-pair">
        <label>{text($effectiveLocale, 'relay.region')}<input required maxlength="64" bind:value={region} autocomplete="off" /></label>
        <label>{text($effectiveLocale, 'relay.bucket')}<input required maxlength="63" bind:value={bucket} autocomplete="off" /></label>
      </div>
      <label>{text($effectiveLocale, 'relay.prefix')}<input required maxlength="128" bind:value={prefix} autocomplete="off" /></label>
      <label class="relay-switch"><span>{text($effectiveLocale, 'relay.pathStyle')}</span><input type="checkbox" bind:checked={pathStyle} /></label>
      <p class="metadata">{text($effectiveLocale, $store.view?.credentialsConfigured ? 'relay.credentialsSaved' : 'relay.credentialsNeeded')}</p>
      <div class="relay-pair">
        <label>Access Key<input type="password" maxlength="128" bind:value={accessKey} autocomplete="new-password" /></label>
        <label>Secret Key<input type="password" maxlength="256" bind:value={secretKey} autocomplete="new-password" /></label>
      </div>
      <label class="relay-switch"><span>{text($effectiveLocale, 'relay.enabled')}</span><input type="checkbox" bind:checked={enabled} /></label>
      <div class="relay-actions">
        <button type="submit">{text($effectiveLocale, 'common.save')}</button>
        <button type="button" disabled={dirty || !$store.view?.credentialsConfigured} on:click={() => store.test()}>{text($effectiveLocale, 'relay.test')}</button>
        <button type="button" disabled={!$store.view?.enabled} on:click={() => store.disable()}>{text($effectiveLocale, 'relay.disable')}</button>
      </div>
    </fieldset>
  </form>
  {#if $store.busy}<p role="status" class="metadata">{text($effectiveLocale, 'common.loading')}</p>
  {:else if $store.status !== 'idle'}<p role="status" class="metadata">{text($effectiveLocale, `relay.${$store.status}`)}</p>{/if}
  {#if $store.view === null || $store.status === 'stale'}<button type="button" disabled={$store.busy} on:click={() => store.load()}>{text($effectiveLocale, 'common.refresh')}</button>{/if}
  <RelayEnrollment allowCreate={!dirty && !$store.busy && ($store.view?.credentialsConfigured ?? false)} changed={() => { void store.load(); }} />
</details>

<style>
  .relay-settings { margin-top: 18px; padding-top: 16px; border-top: 1px solid var(--border-color, #8883); }
  summary { cursor: pointer; font-weight: 600; }
  fieldset { border: 0; padding: 0; margin: 0; min-width: 0; display: grid; gap: 12px; }
  label { display: grid; gap: 6px; font-size: 12px; min-width: 0; }
  input:not([type=checkbox]) { width: 100%; min-width: 0; box-sizing: border-box; }
  .relay-pair { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
  .relay-switch { display: flex; align-items: center; justify-content: space-between; }
  .relay-actions { display: flex; flex-wrap: wrap; gap: 8px; }
  .metadata { line-height: 1.6; }
  @media (max-width: 460px) { .relay-pair { grid-template-columns: 1fr; } }
</style>
