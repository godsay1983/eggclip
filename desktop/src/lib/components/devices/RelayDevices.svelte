<script lang="ts">
  import { onMount } from 'svelte';
  import RelayManualCard from '../clipboard/RelayManualCard.svelte';
  import RelayEnrollment from '../settings/RelayEnrollment.svelte';
  import { createRelayStore } from '$lib/stores/relay';
  const settings=createRelayStore();
  onMount(()=>{void settings.load();});
</script>
<RelayManualCard devicesOnly />
<RelayEnrollment allowCreate={$settings.view?.credentialsConfigured??false} changed={()=>{void settings.load();}} />
