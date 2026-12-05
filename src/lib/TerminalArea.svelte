<script lang="ts">
  // Рабочая область: мониторинг (Dashboard, настройки, SFTP, история) над терминалом.
  // Обе части всегда в DOM — терминальные вкладки не размонтируются при навигации.
  // Пропорции меняет разделитель; развёрнутый терминал занимает всю область.
  // Для 0.8: терминальный слот — это то место, где появится сетка разделений.
  import { t } from './i18n/index.svelte';
  import { clampRatio, monitorShown, ratioFromDrag, type TerminalLayout } from './terminal-layout';
  import type { Snippet } from 'svelte';

  let { layout = $bindable(), monitoringActive, showTerminal, monitor, terminal,
    dragOver = false, onDragover, onDragleave, onDrop }: {
    layout: TerminalLayout;
    monitoringActive: boolean;
    showTerminal: boolean;
    monitor: Snippet;
    terminal: Snippet;
    // A drag from the sidebar is over the terminal area.
    dragOver?: boolean;
    // The page decides what it accepts: true for a server or an open session, and the
    // browser then allows the drop. Anything else passes through untouched.
    onDragover?: (event: DragEvent) => boolean;
    onDragleave?: () => void;
    // Something from the sidebar was dropped on the terminal area.
    onDrop?: (event: DragEvent) => void;
  } = $props();

  function over(event: DragEvent) {
    if (onDragover?.(event) !== true) return;
    event.preventDefault();
  }

  let area: HTMLDivElement;
  let dragging = $state(false);
  let origin = { y: 0, ratio: 0 };

  const shown = $derived(monitorShown(layout, monitoringActive));

  function begin(event: PointerEvent) {
    dragging = true;
    origin = { y: event.clientY, ratio: layout.ratio };
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  }
  function move(event: PointerEvent) {
    if (!dragging || !area) return;
    layout = { ...layout, ratio: ratioFromDrag(origin.ratio, event.clientY - origin.y, area.clientHeight) };
  }
  function end() {
    dragging = false;
  }
  // Разделителем можно пользоваться с клавиатуры.
  function nudge(event: KeyboardEvent) {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    event.preventDefault();
    layout = { ...layout, ratio: clampRatio(layout.ratio + (event.key === 'ArrowUp' ? 0.05 : -0.05)) };
  }
</script>

<!-- The whole area takes drops, so that the first server can be dropped on an empty
     workspace, where the terminal section is still hidden. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="area" class:dragging class:drop-target={dragOver} bind:this={area}
  ondragover={over} ondragleave={() => onDragleave?.()}
  ondrop={e => { if (!onDrop) return; e.preventDefault(); onDragleave?.(); onDrop(e); }}>
  {#if showTerminal && shown}
    <section class="monitor" style:flex-grow={layout.ratio} aria-label={t('term.monitor')}>
      {@render monitor()}
    </section>
    <!-- Focusable separator is the WAI-ARIA pattern for a resizable splitter. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div class="splitter" role="separator" aria-orientation="horizontal" aria-label={t('term.splitter')}
      aria-valuenow={Math.round(layout.ratio * 100)} aria-valuemin={15} aria-valuemax={85} tabindex="0"
      onpointerdown={begin} onpointermove={move} onpointerup={end} onpointercancel={end} onkeydown={nudge}>
      <i></i>
    </div>
  {:else if !showTerminal}
    <section class="monitor fill">
      {@render monitor()}
    </section>
  {/if}
  <section class="terminals" class:hidden={!showTerminal} class:fill={showTerminal && !shown}
    style:flex-grow={shown ? 1 - layout.ratio : 1} aria-label={t('tabs.terminal')}>
    {@render terminal()}
  </section>
  {#if dragOver}
    <div class="drop-hint" aria-hidden="true">{t('windows.dropHint')}</div>
  {/if}
</div>

<style>
  .area {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .area.dragging { user-select: none; cursor: row-resize; }
  .monitor, .terminals {
    flex-basis: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .monitor { overflow: hidden; }
  .monitor.fill { flex: 1 1 0; }
  .terminals.hidden { display: none; }
  .terminals.fill { flex: 1 1 0; }
  /* While a server or a session is dragged over the area, show where it will land. */
  .area.drop-target { position: relative; outline: 2px dashed var(--ring); outline-offset: -4px; border-radius: 12px; }
  .drop-hint {
    position: absolute; inset: 0; z-index: 5; display: grid; place-items: center;
    background: color-mix(in srgb, var(--background) 72%, transparent);
    color: var(--foreground); font-size: 12px; pointer-events: none; border-radius: 12px;
  }
  .splitter {
    flex-shrink: 0;
    height: 10px;
    margin: -2px 0;
    display: grid;
    place-items: center;
    cursor: row-resize;
    touch-action: none;
    border-radius: 6px;
    z-index: 1;
  }
  .splitter i {
    display: block;
    width: 44px;
    height: 3px;
    border-radius: 2px;
    background: var(--line);
    transition: background .12s, width .12s;
  }
  .splitter:hover i, .splitter:focus-visible i, .dragging .splitter i {
    background: var(--ring);
    width: 64px;
  }
  .splitter:focus-visible { outline: none; }
</style>
