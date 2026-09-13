<script lang="ts">
  import { modeText } from "$lib/i18n/sync-mode";
  import { syncMode } from '$lib/stores/sync-mode';
  import { effectiveLocale } from '$lib/i18n';

</script>
<section class="mode-settings">
  <h3>{modeText($effectiveLocale,'title')}</h3>
  <div class="mode-options" aria-label={modeText($effectiveLocale,'title')}>
    <button class:active={$syncMode.mode==='s3'} aria-pressed={$syncMode.mode==='s3'} disabled={!$syncMode.ready||$syncMode.busy} on:click={()=>syncMode.select('s3')}>{modeText($effectiveLocale,'s3')}</button>
    <button class:active={$syncMode.mode==='lan'} aria-pressed={$syncMode.mode==='lan'} disabled={!$syncMode.ready||$syncMode.busy} on:click={()=>syncMode.select('lan')}>{modeText($effectiveLocale,'lan')}</button>
  </div>
  <p>{modeText($effectiveLocale,'hint')}</p>
  {#if $syncMode.error}<p role="alert">{modeText($effectiveLocale,'failed')}</p><button class="retry" on:click={()=>syncMode.load()}>{modeText($effectiveLocale,'retry')}</button>{/if}
</section>
<style>
  .mode-settings{padding:16px;margin-bottom:18px;border:1px solid var(--line);border-radius:20px;background:var(--card)}
  .mode-options{display:flex;gap:8px;padding:4px;background:var(--control);border-radius:24px}
  .mode-options button{flex:1;min-width:0;min-height:38px;padding:8px 12px;border:0;border-radius:20px;background:transparent;color:var(--muted);font:inherit;font-size:14px;cursor:pointer}
  .mode-options button.active{background:var(--primary);color:#342b17}
  .mode-options button:disabled{cursor:default;opacity:.5}
  .retry{margin-top:10px;border:0;border-radius:18px;padding:8px 14px;background:var(--control);color:var(--text);cursor:pointer}
  h3{margin:0 0 12px;font-size:16px}p{font-size:12px;color:var(--muted);line-height:1.6;margin:12px 0 0}
</style>
