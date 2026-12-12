<script lang="ts">
  // Left panel: favourites, the nested group tree with collapsing, and drag-and-drop
  // for servers and groups. Every change goes through callbacks; the logic itself lives
  // in organisation.ts and is covered by tests.
  import { GROUP_MAX, createGroup, deleteGroup, groupPath, isFavourite, moveGroup, moveServer,
    renameGroup, tree, type Group, type Organisation, type TreeNode } from './organisation';
  import { backend, t } from './i18n/index.svelte';
  import { Button } from '$lib/components/ui/button';
  import { customTitle, type Tab } from './terminal-tabs';
  import { readDrag, writeDrag, type Dragged } from './drag-payload';
  import type { HostState } from './monitor';

  // One workspace heading of the "Terminals" section with its open sessions.
  export type TerminalGroup = { id: number; name: string | null; current: boolean; tabs: Tab[] };

  let { servers, org, filtered, selected, collapsed, info, query, terminals, selectedTabId = null, terminalDraggable = false,
    onOrganisation, onSelect, onToggleFavourite, onShowTerminal, onDropTerminal, onContextMenu }: {
    servers: string[];
    org: Organisation;
    filtered: string[];
    selected: string;
    collapsed: boolean;
    query: string;
    info: (host: string) => HostState;
    // Open sessions of every workspace, grouped by workspace.
    terminals: TerminalGroup[];
    // Active session of the current workspace, to mark it in the list.
    selectedTabId?: number | null;
    // Dragging a session is offered only where dropping it makes sense.
    terminalDraggable?: boolean;
    onOrganisation: (next: Organisation | null) => void;
    onSelect: (host: string) => void;
    onToggleFavourite: (host: string) => void;
    // Bring a session of another workspace into view (switches to that workspace).
    onShowTerminal: (tabId: number) => void;
    // A session was dropped on a workspace heading.
    onDropTerminal: (tabId: number, workspaceId: number) => void;
    // Right click on a server: the parent shows its menu.
    onContextMenu?: (event: MouseEvent, host: string) => void;
  } = $props();

  let folded = $state<Record<string, boolean>>({});
  let renaming = $state<string | null>(null);
  let renameDraft = $state('');
  // Inline create form: the parent group id (null = root); undefined = closed.
  let creating = $state<string | null | undefined>(undefined);
  let createName = $state('');
  let dragAlias = $state('');
  let dragGroup = $state('');
  let dropOver = $state('');
  let error = $state('');

  let view = $derived(tree(org, servers));
  let favourites = $derived(filtered.filter(host => isFavourite(org, host)));
  let searching = $derived(query.trim().length > 0);

  function commit(next: Organisation | null, message: string) {
    if (!next) { error = message; return; }
    error = '';
    onOrganisation(next);
  }

  function submitCreate() {
    if (creating === undefined) return;
    const next = createGroup(org, createName, creating);
    commit(next, t(org.groups.length >= GROUP_MAX ? 'settings.syncRecordLimit' : 'sidebar.error.create'));
    if (next) creating = undefined;
  }

  function submitRename() {
    if (!renaming) return;
    commit(renameGroup(org, renaming, renameDraft), t('sidebar.error.name'));
    renaming = null;
  }

  // A dragged server goes into the target group (null = "no group"); a dragged group
  // becomes the target's child. Dropping a group on itself or a descendant is refused.
  function dropOn(targetId: string | null) {
    if (dragAlias) onOrganisation(moveServer(org, dragAlias, targetId));
    else if (dragGroup) commit(moveGroup(org, dragGroup, targetId), t('sidebar.error.nest'));
    endDrag();
  }

  function endDrag() {
    dragAlias = '';
    dragGroup = '';
    dropOver = '';
  }

  function dragServer(event: DragEvent, host: string) {
    dragAlias = host;
    dragGroup = '';
    // The typed payload lets the workspace area tell a server from an open session.
    writeDrag(event.dataTransfer, { kind: 'server', alias: host });
  }

  function dragTerminal(event: DragEvent, tab: Tab) {
    writeDrag(event.dataTransfer, { kind: 'terminal', tabId: tab.id });
  }

  // Workspace headings accept open sessions only; a server dropped there starts nothing.
  function acceptsSession(event: DragEvent, workspaceId: number): Dragged | undefined {
    const item = readDrag(event.dataTransfer);
    if (!item || item.kind !== 'terminal' || !terminalDraggable) return;
    event.preventDefault();
    dropOver = `ws:${workspaceId}`;
    return item;
  }

  function dropSession(event: DragEvent, workspaceId: number) {
    event.preventDefault();
    event.stopPropagation();
    dropOver = '';
    const item = readDrag(event.dataTransfer);
    if (item?.kind === 'terminal') onDropTerminal(item.tabId, workspaceId);
  }

  const terminalTitle = (tab: Tab): string => customTitle(tab) ?? t('tabs.localTitle', { shell: tab.host });

  function dragGroupStart(event: DragEvent, id: string) {
    dragGroup = id;
    dragAlias = '';
    event.dataTransfer?.setData('text/plain', id);
    if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move';
  }

  const dot = (host: string) => info(host).state;
</script>

{#if !collapsed}
  <!-- Without a favourite the whole section gives its height back. -->
  {#if favourites.length}
    <p class="label fav-head" class:over={dropOver === '__fav__'}
      ondragover={e => { if (dragAlias) { e.preventDefault(); dropOver = '__fav__'; } }}
      ondragleave={() => { if (dropOver === '__fav__') dropOver = ''; }}
      ondrop={e => { e.preventDefault(); if (dragAlias) onToggleFavourite(dragAlias); endDrag(); }}>
      {t('sidebar.favourites')} · {favourites.length}
    </p>
    <div class="hosts favourites">
      {#each favourites as host (host)}
        {@render server(host, true)}
      {/each}
    </div>
  {/if}

  {#if terminals.length}
    <p class="label">{t('sidebar.terminals')}</p>
    <div class="terminals" role="list" aria-label={t('sidebar.terminals')}>
      {#each terminals as group (group.id)}
        <!-- The workspace heading is the drop target for a session of another workspace. -->
        <p class="label ws-head" class:over={dropOver === `ws:${group.id}`}
          ondragover={e => acceptsSession(e, group.id)}
          ondragleave={() => { if (dropOver === `ws:${group.id}`) dropOver = ''; }}
          ondrop={e => dropSession(e, group.id)}>
          {group.name ?? t('workspaces.default')}{#if group.current} · {t('sidebar.current')}{/if}
        </p>
        {#each group.tabs as tab (tab.id)}
          <Button type="button" variant="unstyled"
            class={['fr-btn-sidebar-server', { selected: group.current && tab.id === selectedTabId }]}
            draggable={terminalDraggable} title={t('sidebar.terminalHint')}
            onclick={() => onShowTerminal(tab.id)} ondragstart={e => dragTerminal(e, tab)}>
            <i class:ok={tab.state === 'connected'} class:failed={tab.state === 'exited'} aria-hidden="true"></i>
            {terminalTitle(tab)}
          </Button>
        {/each}
      {/each}
    </div>
  {/if}

  <!-- The heading shows up with the first group. -->
  {#if org.groups.length}<p class="label">{t('sidebar.groups')} · {org.groups.length}</p>{/if}
  <div class="tree" role="tree" aria-label={t('sidebar.groupsLabel')} tabindex="0" ondragend={endDrag}>
    {#if searching}
      <!-- While searching the tree is flattened so every match is visible at once. -->
      {#each filtered as host (host)}
        {@render server(host, true)}
      {/each}
    {:else}
      {#each view.roots as node (node.group.id)}
        {@render branch(node, 0)}
      {/each}
      <p class="label" class:ungrouped-label={org.groups.length > 0}>{t('sidebar.ungrouped')} · {view.ungrouped.length}</p>
      <div class="hosts ungrouped" role="group" aria-label={t('sidebar.ungrouped')}
        ondragover={e => { if (dragAlias || dragGroup) { e.preventDefault(); dropOver = '__root__'; } }}
        ondragleave={() => { if (dropOver === '__root__') dropOver = ''; }}
        ondrop={e => { e.preventDefault(); dropOn(null); }}>
        {#each view.ungrouped as host (host)}
          {@render server(host, true)}
        {:else}
          <small class="hint">{t('sidebar.ungroupedHint')}</small>
        {/each}
      </div>
    {/if}
  </div>

  {#if creating !== undefined}
    <form class="group-form" onsubmit={e => { e.preventDefault(); submitCreate(); }}>
      <input placeholder={creating === null ? t('sidebar.newGroupName') : t('sidebar.newSubgroupName')} bind:value={createName}
        maxlength="128" aria-label={t('sidebar.newGroupName')} />
      <div class="row">
        <Button type="submit" variant="unstyled" class="fr-btn-sidebar-form" disabled={!createName.trim()}>{t('sidebar.create')}</Button>
        <Button type="button" variant="unstyled" class="fr-btn-sidebar-form" onclick={() => { creating = undefined; error = ''; }}>{t('app.cancel')}</Button>
      </div>
    </form>
  {:else}
    <Button type="button" variant="unstyled" class="fr-btn-sidebar-form fr-btn-sidebar-add"
      onclick={() => { creating = null; createName = ''; error = ''; }}>{t('sidebar.addGroup')}</Button>
  {/if}
  {#if error}<small class="error" role="alert">{backend(error)}</small>{/if}
{/if}

{#snippet server(host: string, draggable: boolean)}
  <Button type="button" variant="unstyled" class={['fr-btn-sidebar-server', { selected: selected === host }]} {draggable}
    onclick={() => onSelect(host)}
    oncontextmenu={e => onContextMenu?.(e, host)}
    ondragstart={e => dragServer(e, host)}>
    <i class:ok={dot(host) === 'ok'} class:locked={dot(host) === 'locked'} class:failed={dot(host) === 'offline' || dot(host) === 'hostkey'}></i>
    {host}
    <span class="star" class:on={isFavourite(org, host)} role="button" tabindex="0"
      title={isFavourite(org, host) ? t('sidebar.favouriteRemove') : t('sidebar.favouriteAdd')}
      onclick={e => { e.stopPropagation(); onToggleFavourite(host); }}
      onkeydown={e => { if (e.key === 'Enter') { e.stopPropagation(); onToggleFavourite(host); } }}>
      {isFavourite(org, host) ? '★' : '☆'}
    </span>
  </Button>
{/snippet}

{#snippet branch(node: TreeNode, depth: number)}
  {@const id = node.group.id}
  {@const open = !folded[id]}
  <div class="node" role="treeitem" aria-expanded={open} aria-selected="false">
    <div class="group" class:over={dropOver === id} role="group" 
      style:padding-left={`${depth * 14}px`}
      draggable="true"
      ondragstart={e => dragGroupStart(e, id)}
      ondragover={e => { if ((dragAlias || dragGroup) && dragGroup !== id) { e.preventDefault(); dropOver = id; } }}
      ondragleave={() => { if (dropOver === id) dropOver = ''; }}
      ondrop={e => { e.preventDefault(); e.stopPropagation(); dropOn(id); }}>
      <Button type="button" variant="unstyled" class={['fr-btn-sidebar-twist', { open }]}
        aria-label={open ? t('sidebar.collapse') : t('sidebar.expand')}
        onclick={() => { folded[id] = !folded[id]; }}>▸</Button>
      {#if renaming === id}
        <input class="rename" bind:value={renameDraft} maxlength="128" aria-label={t('sidebar.newGroupTitle')}
          onkeydown={e => { if (e.key === 'Enter') { e.preventDefault(); submitRename(); } if (e.key === 'Escape') renaming = null; }}
          onblur={submitRename} />
      {:else}
        <Button type="button" variant="unstyled" class="fr-btn-sidebar-name" title={groupPath(org.groups, id)}
          onclick={() => { folded[id] = !folded[id]; }}>
          {node.group.name}
          <small>{node.servers.length}</small>
        </Button>
        <span class="tools">
          <Button type="button" variant="unstyled" class="fr-btn-sidebar-tool" title={t('sidebar.nestedGroup')}
            onclick={() => { creating = id; createName = ''; }}>+</Button>
          <Button type="button" variant="unstyled" class="fr-btn-sidebar-tool" title={t('sidebar.rename')}
            onclick={() => { renaming = id; renameDraft = node.group.name; }}>✎</Button>
          <Button type="button" variant="unstyled" class="fr-btn-sidebar-tool" title={t('sidebar.deleteGroup')}
            onclick={() => commit(deleteGroup(org, id), '')}>×</Button>
        </span>
      {/if}
    </div>
    {#if open}
      <div class="children" style:padding-left={`${depth * 14 + 14}px`}>
        {#each node.servers as host (host)}
          {@render server(host, true)}
        {/each}
        {#each node.children as child (child.group.id)}
          {@render branch(child, depth + 1)}
        {/each}
      </div>
    {/if}
  </div>
{/snippet}

<style>
  .label { font-size: 10px; color: var(--muted-foreground); letter-spacing: 1px; margin: 10px 0 4px; }
  .label:first-child { margin-top: 0; }
  .tree { flex: 1; min-height: 0; overflow-y: auto; }
  .hosts { display: flex; flex-direction: column; gap: 4px; }
  .hint { font-size: 10px; padding: 2px 0 2px 6px; display: block; }
  .error { color: var(--error); font-size: 11px; }

  .group {
    display: flex; align-items: center; gap: 8px; width: 100%; min-width: 0;
    border: 1px solid transparent; background: transparent; color: var(--text);
    text-align: left; font: inherit; border-radius: 9px; padding: 6px 8px; box-sizing: border-box;
  }
  .group:hover { background: color-mix(in srgb, var(--surface) 60%, transparent); }

  .star { margin-left: auto; color: var(--muted-foreground); font-size: 12px; padding: 0 2px; cursor: pointer; }
  .star.on { color: var(--warning); }
  .fav-head { border-radius: 8px; padding: 4px 6px; }
  .fav-head.over { background: color-mix(in srgb, #d5b66a 25%, transparent); outline: 1px dashed #9c8248; }
  .group.over { background: color-mix(in srgb, var(--ring) 22%, transparent); outline: 1px dashed var(--ring); }

  .terminals { display: flex; flex-direction: column; gap: 2px; margin-bottom: 4px; }
  .ws-head { border-radius: 8px; padding: 4px 6px; }
  .ws-head.over { background: color-mix(in srgb, var(--ring) 22%, transparent); outline: 1px dashed var(--ring); }

  .node { margin-bottom: 2px; }
  .tools { display: none; gap: 2px; }
  .group:hover .tools { display: flex; }
  .group .rename { flex: 1; font: inherit; color: var(--text); background: var(--panel); border: 1px solid var(--ring); border-radius: 8px; padding: 2px 6px; min-width: 0; }
  .children { display: flex; flex-direction: column; gap: 2px; }

  .group-form { display: flex; flex-direction: column; gap: 6px; padding: 8px; border: 1px solid var(--line); border-radius: 12px; background: var(--surface); }
  .group-form .row { display: flex; gap: 6px; }
  .ungrouped-label { margin-top: 8px; }
</style>
