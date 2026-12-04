<script lang="ts">
  // Глобальные стили: токены и утилиты дизайн-системы (shadcn-svelte, 0.7.2).
  import "../app.css";

  let { children } = $props();
</script>

{@render children()}
