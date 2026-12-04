<script lang="ts">
  import { Button } from '$lib/components/ui/button';
  import TerminalPane from './TerminalPane.svelte';
  import { t } from './i18n/index.svelte';
  import { paneGeometry, type Divider } from './pane-geometry';
  import { listPanes, rowWindows, type PaneLayout, type SplitAxis } from './terminal-panes';
  import { customTitle, type Tab, type Tabs } from './terminal-tabs';

  let { workspaceId, layout, tabs, mounted, visible, locked, canResume, onSelect, onActivate, onResize, onResume, onState }: {
    workspaceId: number;
    layout: PaneLayout;
    tabs: Tabs;
    mounted: Tab[];
    visible: boolean;
    locked: boolean;
    canResume: (tab: Tab) => boolean;
    // Legacy layouts: focus selects a window as the active area.
    onSelect: (id: number) => void;
    // Fixed layout: make a top-row terminal the active one (the two windows swap their tabs).
    // Its heading and the focus inside it both select it.
    onActivate: (windowId: number) => void;
    onResize: (id: number, ratio: number) => void;
    onResume: (id: number) => void;
    onState: (id: number, state: 'connected' | 'exited', exitCode: number | null) => void;
  } = $props();

  let width = $state(0);
  let height = $state(0);
  let drag = $state<{ workspace: number; pointer: number; divider: Divider; origin: number } | null>(null);
  const geometry = $derived(paneGeometry(layout, width, height));
  const numbers = $derived(new Map(listPanes(layout.root).map((pane, index) => [pane.id, index + 1])));
  const slots = $derived(new Map(geometry.panes.filter(({ pane }) => pane.tabId !== null)
    .map(slot => [slot.pane.tabId, slot])));
  const header = $derived(layout.root.kind === 'split' ? 28 : 0);
  // Windows of the fixed top row, where a heading names the terminal it shows.
  const row = $derived(new Set(rowWindows(layout).map(pane => pane.id)));
  const title = (tab: Tab): string => customTitle(tab) ?? t('tabs.localTitle', { shell: tab.host });

  const coordinate = (event: PointerEvent, axis: SplitAxis) => axis === 'x' ? event.clientX : event.clientY;

  function begin(event: PointerEvent, divider: Divider) {
    if (!event.isPrimary || event.button !== 0) return;
    drag = { workspace: workspaceId, pointer: event.pointerId, divider, origin: coordinate(event, divider.axis) };
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  }

  function move(event: PointerEvent) {
    if (!drag || drag.workspace !== workspaceId || drag.pointer !== event.pointerId) return;
    const { divider, origin } = drag;
    onResize(divider.id, divider.ratio + (coordinate(event, divider.axis) - origin) / divider.length);
  }

  function end(event: PointerEvent) {
    if (drag?.pointer === event.pointerId) drag = null;
  }

  function nudge(event: KeyboardEvent, divider: Divider) {
    const [backward, forward] = divider.axis === 'x' ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown'];
    if (event.key !== backward && event.key !== forward) return;
    event.preventDefault();
    onResize(divider.id, divider.ratio + (event.key === backward ? -0.05 : 0.05));
  }
</script>

<div class="stage" bind:clientWidth={width} bind:clientHeight={height}>
  <div class="surface" class:dragging={drag?.workspace === workspaceId}
    style:width={`${geometry.width}px`} style:height={`${geometry.height}px`}>
    {#each geometry.panes as { pane, rectangle } (pane.id)}
      {@const tab = pane.tabId === null ? undefined : tabs.byId[pane.tabId]}
      <div class="frame" class:focused={layout.active === pane.id && header > 0}
        data-terminal-pane={pane.id}
        style:left={`${rectangle.x}px`} style:top={`${rectangle.y}px`}
        style:width={`${rectangle.width}px`} style:height={`${rectangle.height}px`}>
        {#if header > 0}
          <div class="pane-heading" style:height={`${header}px`}>
            <Button variant="unstyled" class="fr-btn-workspace toolbar"
              aria-pressed={layout.active === pane.id} disabled={!!tab && locked}
              title={row.has(pane.id) ? (tab ? t('panes.activateHint') : t('panes.emptyHint')) : undefined}
              onclick={() => (row.has(pane.id) ? onActivate(pane.id) : onSelect(pane.id))}>
              {row.has(pane.id) && tab ? title(tab) : t('panes.number', { number: numbers.get(pane.id) ?? 1 })}
            </Button>
          </div>
        {/if}
        {#if !tab || tab.state === 'idle'}
          <div class="placeholder">
            <p>{t(tab ? 'workspaces.savedTab' : 'panes.emptyHint')}</p>
            {#if tab}
              <Button variant="unstyled" class="fr-btn-workspace active" disabled={!canResume(tab)}
                onclick={() => onResume(tab.id)}>{t('workspaces.start')}</Button>
            {/if}
          </div>
        {/if}
      </div>
    {/each}

    <!-- A flat list holds every running pane across workspace and layout changes. -->
    {#each mounted as tab (tab.id)}
      {@const slot = slots.get(tab.id)}
      <div class="session-slot" class:in-frame={header > 0} hidden={!visible || !slot} data-terminal-tab={tab.id}
        style:left={slot ? `${slot.rectangle.x}px` : undefined}
        style:top={slot ? `${slot.rectangle.y + header}px` : undefined}
        style:width={slot ? `${slot.rectangle.width}px` : undefined}
        style:height={slot ? `${slot.rectangle.height - header}px` : undefined}>
        <TerminalPane tabId={tab.id} kind={tab.kind} host={tab.host} {locked}
          visible={visible && !!slot} focused={slot?.pane.id === layout.active}
          onFocus={() => { if (!locked && visible && slot && slot.pane.id !== layout.active) (row.has(slot.pane.id) ? onActivate(slot.pane.id) : onSelect(slot.pane.id)); }}
          {onState} />
      </div>
    {/each}

    {#each geometry.dividers as divider (divider.id)}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <div class="divider" class:vertical={divider.axis === 'x'} role="separator" tabindex="0"
        aria-label={t('panes.divider')} aria-orientation={divider.axis === 'x' ? 'vertical' : 'horizontal'}
        aria-valuenow={Math.round(divider.ratio * 100)} aria-valuemin={0} aria-valuemax={100}
        style:left={`${divider.rectangle.x}px`} style:top={`${divider.rectangle.y}px`}
        style:width={`${divider.rectangle.width}px`} style:height={`${divider.rectangle.height}px`}
        onpointerdown={event => begin(event, divider)} onpointermove={move} onpointerup={end}
        onpointercancel={end} onlostpointercapture={end} onkeydown={event => nudge(event, divider)}>
        <span></span>
      </div>
    {/each}
  </div>
</div>

<style>
  .stage { flex: 1; min-height: 0; min-width: 0; overflow: auto; }
  .surface { position: relative; }
  .dragging { user-select: none; }
  .frame, .session-slot, .divider { position: absolute; box-sizing: border-box; }
  .frame {
    display: flex;
    flex-direction: column;
    overflow: hidden;
    border-radius: 12px;
    background: var(--panel);
    box-shadow: inset 0 0 0 1px var(--line);
  }
  .frame.focused { box-shadow: inset 0 0 0 2px var(--ring); }
  .pane-heading { flex: none; display: flex; align-items: center; padding-inline: 5px; }
  .pane-heading :global(button[aria-pressed='true']) { color: var(--ring); }
  .placeholder {
    flex: 1;
    display: grid;
    align-content: center;
    justify-items: center;
    padding: 8px;
    color: var(--muted-foreground);
    text-align: center;
  }
  .placeholder p { margin: 0 0 6px; }
  .session-slot { display: flex; overflow: hidden; }
  .session-slot.in-frame { padding: 0 2px 2px; }
  .session-slot[hidden] { display: none; }
  .divider {
    display: grid;
    place-items: center;
    cursor: row-resize;
    touch-action: none;
  }
  .divider.vertical { cursor: col-resize; }
  .divider span { width: min(44px, 100%); height: 3px; border-radius: 3px; background: var(--line); }
  .divider.vertical span { width: 3px; height: min(44px, 100%); }
  .divider:hover span, .divider:focus-visible span, .dragging .divider span { background: var(--ring); }
</style>
