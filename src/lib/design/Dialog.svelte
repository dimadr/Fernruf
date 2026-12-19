<script lang="ts">
  // Диалог Fernruf на shadcn Dialog (bits-ui): фокус, ловушка Tab, Escape и закрытие по фону
  // берутся у дизайн-системы, а размеры и цвета — прежние, классами ниже. У открывающего
  // диалога обрабатывает клавиатуру только верхний: bits-ui ведёт стек слоёв.
  import * as Dialog from '$lib/components/ui/dialog';
  import { Button } from '$lib/components/ui/button';
  import { t } from '../i18n/index.svelte';
  import type { Snippet } from 'svelte';

  let { title, label = title, onClose, busy = false, wide = false, children, footer }: {
    title: string;
    label?: string;
    onClose: () => void;
    busy?: boolean;
    wide?: boolean;
    children?: Snippet;
    footer?: Snippet;
  } = $props();

  // Диалог живёт внутри .app, как и раньше: блокировка App Lock (inert) действует и на него.
  const host = typeof document === 'undefined' ? undefined : (document.querySelector<HTMLElement>('.app') ?? undefined);
  // Content's bindable ref defaults to null. Svelte rejects an undefined binding.
  let card = $state<HTMLDivElement | null>(null);

  // Фокус получает первое поле, иначе сама карточка.
  function focusFirst(event: Event) {
    event.preventDefault();
    (card?.querySelector<HTMLElement>('input:not([disabled]), select:not([disabled]), textarea:not([disabled])') ?? card)?.focus();
  }
</script>

<Dialog.Root open onOpenChange={value => { if (!value && !busy) onClose(); }}>
  <Dialog.Content bind:ref={card} class={`fr-dialog${wide ? ' fr-dialog-wide' : ''}`} portalProps={{ to: host }}
    showCloseButton={false} aria-label={label} onOpenAutoFocus={focusFirst}>
    <header class="fr-dialog-header">
      <Dialog.Title class="fr-dialog-title">{title}</Dialog.Title>
      {#if !busy}
        <Button type="button" variant="unstyled" class="fr-btn fr-dialog-dismiss" onclick={onClose} aria-label={t('app.close')}>×</Button>
      {/if}
    </header>
    <div class="fr-dialog-body">
      {@render children?.()}
    </div>
    {#if footer}<footer class="fr-dialog-footer">{@render footer()}</footer>{/if}
  </Dialog.Content>
</Dialog.Root>

<style>
  /* Карточка, заголовок и кнопка создаются компонентами дизайн-системы — классы глобальные. */
  :global([data-slot='dialog-overlay']) {
    background: rgba(0, 0, 0, .5);
    -webkit-backdrop-filter: none;
    backdrop-filter: none;
    animation: none;
  }
  :global(.fr-dialog) {
    display: flex;
    flex-direction: column;
    gap: 0;
    width: min(420px, 100%);
    max-width: calc(100% - 48px);
    max-height: calc(100% - 48px);
    padding: 0;
    font-size: inherit;
    background: var(--card);
    color: var(--foreground);
    border: 1px solid var(--border);
    border-radius: 16px;
    box-shadow: 0 18px 48px rgba(0, 0, 0, .35);
    transition: none;
    animation: none;
    outline: none;
  }
  :global(.fr-dialog-wide) { width: min(620px, 100%); }
  :global(.fr-dialog-title) {
    margin: 0;
    font-size: 16px;
    font-weight: 700;
    line-height: normal;
    color: var(--foreground);
  }
  :global(.fr-dialog-dismiss) {
    height: auto;
    padding: 2px 6px;
    border: 0;
    border-radius: 8px;
    background: transparent;
    color: var(--muted-foreground);
    font-size: 20px;
    line-height: 1;
  }
  :global(.fr-dialog-dismiss:hover) { color: var(--foreground); filter: none; }

  .fr-dialog-header {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 18px 22px 10px;
  }
  .fr-dialog-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 4px 22px 6px;
    color: var(--foreground);
    font-size: 13px;
  }
  .fr-dialog-body :global(p) { margin: 0 0 10px; color: var(--muted-foreground); font-size: 12px; line-height: 1.5; }
  .fr-dialog-body :global(p.strong) { color: var(--foreground); font-size: 13px; }
  .fr-dialog-footer {
    flex-shrink: 0;
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
    padding: 14px 22px 18px;
  }
</style>
