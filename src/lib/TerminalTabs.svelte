<script lang="ts">
  // The tab strip is always visible above the right panel: SSH sessions outlive any
  // navigation between servers, Dashboard, SFTP and Settings.
  import type { Tab } from './terminal-tabs';

  let { tabs, activeId, canOpen, onClose, onActivate, onRename, onOpen }: {
    tabs: Tab[];
    activeId: number | null;
    canOpen: boolean;
    onClose: (id: number) => void;
    onActivate: (id: number) => void;
    onRename: (id: number, title: string) => void;
    onOpen: () => void;
  } = $props();

  let editing = $state<number | null>(null);
  let draft = $state('');

  function beginRename(tab: Tab) {
    editing = tab.id;
    draft = tab.title;
  }

  function commitRename(tab: Tab) {
    if (editing === tab.id) onRename(tab.id, draft);
    editing = null;
  }

  const indicator = (tab: Tab): string =>
    tab.state === 'connected' ? '●' : tab.state === 'exited' ? '○' : '◌';
</script>

{#if tabs.length}
  <div class="tabs" role="tablist" aria-label="SSH-сессии">
    {#each tabs as tab (tab.id)}
      <div class="tab" class:active={tab.id === activeId} class:exited={tab.state === 'exited'}
        role="tab" aria-selected={tab.id === activeId} tabindex="0"
        onkeydown={e => { if (e.key === 'Enter') onActivate(tab.id); }}>
        <span class="dot" class:connected={tab.state === 'connected'}
          class:exited={tab.state === 'exited'} title={tab.state === 'connected' ? 'Сессия активна' : tab.state === 'exited' ? 'Сессия завершена' : 'Подключение'}
          aria-hidden="true">{indicator(tab)}</span>
        {#if editing === tab.id}
          <input class="rename" bind:value={draft} maxlength="64" aria-label="Имя вкладки"
            onkeydown={e => {
              if (e.key === 'Enter') { e.preventDefault(); commitRename(tab); }
              if (e.key === 'Escape') { editing = null; }
            }}
            onblur={() => commitRename(tab)} />
        {:else}
          <button class="title" title={`${tab.host} · двойной клик — переименовать`}
            onclick={() => onActivate(tab.id)} ondblclick={() => beginRename(tab)}>
            {tab.title}
          </button>
        {/if}
        <button class="close" title="Закрыть вкладку" aria-label={`Закрыть ${tab.title}`}
          onclick={e => { e.stopPropagation(); onClose(tab.id); }}>×</button>
      </div>
    {/each}
  </div>
{/if}
<button class="new" onclick={onOpen} title="Открыть SSH-вкладку для выбранного сервера" disabled={!canOpen}>
  + SSH
</button>

<style>
  .tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    flex-shrink: 0;
    margin-bottom: 12px;
  }
  .tab {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 260px;
    padding: 4px 6px 4px 10px;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: var(--surface);
    color: var(--muted);
    font-size: 12px;
  }
  .tab.active { border-color: var(--accent); color: var(--text); }
  .tab.exited { opacity: .6; }
  .tab:focus-visible { outline: 1px solid var(--accent); outline-offset: 1px; }
  .dot { font-size: 10px; color: var(--muted); }
  .dot.connected { color: var(--accent); }
  .dot.exited { color: var(--error); }
  .title {
    border: 0; padding: 0; background: transparent; color: inherit; font: inherit;
    max-width: 180px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .rename {
    font: inherit; color: var(--text); background: var(--panel);
    border: 1px solid var(--accent); border-radius: 8px; padding: 2px 6px; width: 150px;
  }
  .close {
    border: 0; padding: 0 5px; background: transparent; color: var(--muted);
    font-size: 15px; line-height: 1; border-radius: 8px;
  }
  .close:hover { color: var(--error); filter: none; }
  .new {
    align-self: flex-start;
    margin-bottom: 12px;
    font-size: 11px;
    padding: 5px 11px;
    border-radius: 12px;
  }
</style>
