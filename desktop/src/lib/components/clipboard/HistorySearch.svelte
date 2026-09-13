<script lang="ts">
  import { effectiveLocale } from '$lib/i18n';
  import { modeText } from '$lib/i18n/sync-mode';
  export let query = '';
  export let count = 0;
</script>
<div class="history-search">
  <input type="search" maxlength="256" bind:value={query} placeholder={modeText($effectiveLocale,'search')} aria-label={modeText($effectiveLocale,'search')} autocomplete="off" spellcheck="false" />
  {#if query.trim()}<span role="status">{modeText($effectiveLocale,'matches')}: {count}</span>{/if}
</div>
<style>
  .history-search{display:grid;gap:6px;margin:14px 0;min-width:0}
  input{box-sizing:border-box;width:100%;min-width:0;border:1px solid var(--line);border-radius:14px;background:var(--control);color:var(--text);padding:11px 14px;font:inherit;font-size:14px;outline-offset:2px}
  input::placeholder{color:var(--muted)}span{font-size:12px;color:var(--muted)}
</style>
