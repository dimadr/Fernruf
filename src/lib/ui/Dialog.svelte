<script lang="ts">
  // Общая оболочка модального диалога. Всегда отображается внутри `.app`, поэтому
  // наследует переменные текущей темы: карточка и текст имеют тот же контраст, что и
  // остальной интерфейс, в светлой и тёмной теме.
  import { t } from '../i18n/index.svelte';
  import { dialogClosed, dialogOpened, isTopDialog } from './dialog-stack';
  import { onDestroy, onMount } from 'svelte';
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

  let card: HTMLDivElement;
  const token = {};
  onMount(() => { dialogOpened(token); });
  onDestroy(() => { dialogClosed(token); });

  // Пока диалог открыт, фокус не уходит на панель под ним.
  function keepFocus(event: KeyboardEvent) {
    if (event.key !== 'Tab' || !isTopDialog(token)) return;
    const focusable = card.querySelectorAll<HTMLElement>(
      'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex="0"]'
    );
    if (!focusable.length) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }

  function keydown(event: KeyboardEvent) {
    if (event.key === 'Escape' && !busy && isTopDialog(token)) {
      onClose();
      return;
    }
    keepFocus(event);
  }

  $effect(() => {
    (card.querySelector<HTMLElement>('input:not([disabled]), select:not([disabled]), textarea:not([disabled])') ?? card).focus();
  });
</script>

<svelte:window onkeydown={keydown} />

<div class="shade" role="presentation"
  onpointerdown={event => { if (event.target === event.currentTarget && !busy) onClose(); }}>
  <div class="card" class:wide bind:this={card} role="dialog" aria-modal="true" aria-label={label} tabindex="-1">
    <header>
      <h3>{title}</h3>
      {#if !busy}
        <button type="button" class="dismiss" onclick={onClose} aria-label={t('app.close')}>×</button>
      {/if}
    </header>
    <div class="body">{@render children?.()}</div>
    {#if footer}<footer>{@render footer()}</footer>{/if}
  </div>
</div>

<style>
  .shade {
    position: fixed;
    inset: 0;
    z-index: 900;
    display: grid;
    place-items: center;
    padding: 24px;
    box-sizing: border-box;
    background: rgba(0, 0, 0, .5);
  }
  .card {
    width: min(420px, 100%);
    max-height: 100%;
    display: flex;
    flex-direction: column;
    background: var(--panel);
    color: var(--text);
    border: 1px solid var(--line);
    border-radius: 16px;
    box-shadow: 0 18px 48px rgba(0, 0, 0, .35);
    outline: none;
  }
  .card.wide { width: min(620px, 100%); }
  header {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 18px 22px 10px;
  }
  h3 { margin: 0; font-size: 16px; color: var(--text); }
  .dismiss {
    border: 0;
    background: transparent;
    color: var(--muted-foreground);
    font-size: 20px;
    line-height: 1;
    padding: 2px 6px;
    border-radius: 8px;
  }
  .dismiss:hover { color: var(--text); filter: none; }
  .body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 4px 22px 6px;
    color: var(--text);
    font-size: 13px;
  }
  .body :global(p) { margin: 0 0 10px; color: var(--muted-foreground); font-size: 12px; line-height: 1.5; }
  .body :global(p.strong) { color: var(--text); font-size: 13px; }
  footer {
    flex-shrink: 0;
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
    padding: 14px 22px 18px;
  }
</style>
