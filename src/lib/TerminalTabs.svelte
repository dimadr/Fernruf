<script lang="ts">
  // Полоса вкладок над правой панелью: SSH-сессии и локальные терминалы живут здесь
  // дольше любой навигации между серверами, Dashboard, SFTP и настройками.
  import { t } from './i18n/index.svelte';
  import { customTitle, type Tab } from './terminal-tabs';

  let { tabs, activeId, canOpen, canOpenLocal = canOpen, onClose, onActivate, onRename, onOpen, onOpenLocal }: {
    tabs: Tab[];
    activeId: number | null;
    canOpen: boolean;
    canOpenLocal?: boolean;
    onClose: (id: number) => void;
    onActivate: (id: number) => void;
    onRename: (id: number, title: string) => void;
    onOpen: () => void;
    onOpenLocal: () => void;
  } = $props();

  let editing = $state<number | null>(null);
  let draft = $state('');

  function beginRename(tab: Tab) {
    editing = tab.id;
    draft = customTitle(tab) ?? '';
  }

  function commitRename(tab: Tab) {
    if (editing === tab.id) onRename(tab.id, draft);
    editing = null;
  }

  const indicator = (tab: Tab): string =>
    tab.state === 'connected' ? '●' : tab.state === 'exited' ? '○' : '◌';
  // Локальная оболочка называется в интерфейсе; пользовательское имя важнее.
  const title = (tab: Tab): string =>
    customTitle(tab) ?? t('tabs.localTitle', { shell: tab.host });
  const stateLabel = (tab: Tab): string =>
    tab.state === 'connected' ? t('tabs.active') : tab.state === 'exited' ? t('tabs.exited') : t('tabs.connecting');
</script>

{#if tabs.length}
  <div class="tabs" role="tablist" aria-label={t('tabs.list')}>
    {#each tabs as tab (tab.id)}
      <div class="tab" class:local={tab.kind === 'local'} class:active={tab.id === activeId} class:exited={tab.state === 'exited'}
        role="tab" aria-selected={tab.id === activeId} tabindex="0"
        onkeydown={e => { if (e.key === 'Enter') onActivate(tab.id); }}>
        <span class="dot" class:connected={tab.state === 'connected'}
          class:exited={tab.state === 'exited'} title={stateLabel(tab)}
          aria-hidden="true">{indicator(tab)}</span>
        {#if editing === tab.id}
          <input class="rename" bind:value={draft} maxlength="64" aria-label={t('tabs.renameLabel')}
            onkeydown={e => {
              if (e.key === 'Enter') { e.preventDefault(); commitRename(tab); }
              if (e.key === 'Escape') { editing = null; }
            }}
            onblur={() => commitRename(tab)} />
        {:else}
          <button class="title" title={t('tabs.renameHint', { host: tab.host })}
            onclick={() => onActivate(tab.id)} ondblclick={() => beginRename(tab)}>
            {title(tab)}
          </button>
        {/if}
        <button class="close" title={t('tabs.close')} aria-label={t('tabs.closeNamed', { title: title(tab) })}
          onclick={e => { e.stopPropagation(); onClose(tab.id); }}>×</button>
      </div>
    {/each}
  </div>
{/if}
<div class="open">
  <button class="new" onclick={onOpen} title={t('tabs.openSsh')} disabled={!canOpen}>{t('tabs.openSshShort')}</button>
  <button class="new" onclick={onOpenLocal} title={t('tabs.openLocal')} disabled={!canOpenLocal}>{t('tabs.openLocalShort')}</button>
</div>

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
    color: var(--muted-foreground);
    font-size: 12px;
  }
  .tab.active { border-color: var(--ring); color: var(--text); }
  .tab.exited { opacity: .6; }
  .tab:focus-visible { outline: 1px solid var(--ring); outline-offset: 1px; }
  .dot { font-size: 10px; color: var(--muted-foreground); }
  .dot.connected { color: var(--ring); }
  .dot.exited { color: var(--error); }
  .title {
    border: 0; padding: 0; background: transparent; color: inherit; font: inherit;
    max-width: 180px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .tab.local .dot { color: var(--muted-foreground); }
  .tab.local.active .dot { color: var(--ring); }
  .rename {
    font: inherit; color: var(--text); background: var(--panel);
    border: 1px solid var(--ring); border-radius: 8px; padding: 2px 6px; width: 150px;
  }
  .close {
    border: 0; padding: 0 5px; background: transparent; color: var(--muted-foreground);
    font-size: 15px; line-height: 1; border-radius: 8px;
  }
  .close:hover { color: var(--error); filter: none; }
  .open { display: flex; gap: 6px; flex-shrink: 0; margin-bottom: 12px; }
  .new {
    font-size: 11px;
    padding: 5px 11px;
    border-radius: 12px;
  }
</style>
