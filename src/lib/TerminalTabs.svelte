<script lang="ts">
  // Полоса вкладок над правой панелью: SSH-сессии и локальные терминалы живут здесь
  // дольше любой навигации между серверами, Dashboard, SFTP и настройками.
  import { t } from './i18n/index.svelte';
  import { Button } from '$lib/components/ui/button';
  import { customTitle, type Tab } from './terminal-tabs';

  let { tabs, activeId, canOpen, canOpenLocal = canOpen, canMove, onClose, onActivate, onRename, onOpen, onOpenLocal, onMove }: {
    tabs: Tab[];
    activeId: number | null;
    canOpen: boolean;
    canOpenLocal?: boolean;
    canMove: boolean;
    onClose: (id: number) => void;
    onActivate: (id: number) => void;
    onRename: (id: number, title: string) => void;
    onOpen: () => void;
    onOpenLocal: () => void;
    onMove: (id: number) => void;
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
    tab.state === 'connected' ? '●' : tab.state === 'idle' || tab.state === 'exited' ? '○' : '◌';
  // Локальная оболочка называется в интерфейсе; пользовательское имя важнее.
  const title = (tab: Tab): string =>
    customTitle(tab) ?? t('tabs.localTitle', { shell: tab.host });
  const stateLabel = (tab: Tab): string =>
    tab.state === 'idle' ? t('workspaces.idle')
      : tab.state === 'connected' ? t('tabs.active') : tab.state === 'exited' ? t('tabs.exited') : t('tabs.connecting');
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
          <Button type="button" variant="unstyled" class="fr-btn-tab-title" title={t('tabs.renameHint', { host: tab.host })}
            onclick={() => onActivate(tab.id)} ondblclick={() => beginRename(tab)}>
            {title(tab)}
          </Button>
        {/if}
        <Button type="button" variant="unstyled" class="fr-btn-tab-close" title={t('tabs.close')}
          aria-label={t('tabs.closeNamed', { title: title(tab) })} onclick={e => { e.stopPropagation(); onClose(tab.id); }}>×</Button>
      </div>
    {/each}
  </div>
{/if}
<div class="open">
  <Button type="button" variant="unstyled" class="fr-btn-tab-new" onclick={onOpen}
    title={t('tabs.openSsh')} disabled={!canOpen}>{t('tabs.openSshShort')}</Button>
  <Button type="button" variant="unstyled" class="fr-btn-tab-new" onclick={onOpenLocal}
    title={t('tabs.openLocal')} disabled={!canOpenLocal}>{t('tabs.openLocalShort')}</Button>
  {#if canMove && activeId !== null}
    <Button variant="unstyled" class="fr-btn-workspace toolbar"
      onclick={() => { if (activeId !== null) onMove(activeId); }}>{t('workspaces.move')}</Button>
  {/if}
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
  .tab.local .dot { color: var(--muted-foreground); }
  .tab.local.active .dot { color: var(--ring); }
  .rename {
    font: inherit; color: var(--text); background: var(--panel);
    border: 1px solid var(--ring); border-radius: 8px; padding: 2px 6px; width: 150px;
  }
  .open { display: flex; flex-wrap: wrap; gap: 6px; flex-shrink: 0; margin-bottom: 12px; }
</style>
