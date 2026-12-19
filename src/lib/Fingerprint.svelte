<script lang="ts">
  import { fingerprintSegments } from './ssh-tofu';

  let { kind, value }: { kind: string; value: string } = $props();
  const segments = $derived(fingerprintSegments(value));
</script>

<p class="fr-fingerprint"><strong>{kind}</strong><code>{#each segments as segment, index}{#if index}<wbr />{/if}{segment}{/each}</code></p>
