<script lang="ts">
  // Left panel: favourites, the nested group tree with collapsing, and drag-and-drop
  // for servers and groups. Every change goes through callbacks; the logic itself lives
  // in organisation.ts and is covered by tests.
  import { createGroup, deleteGroup, groupPath, isFavourite, moveGroup, moveServer,
    renameGroup, tree, type Group, type Organisation, type TreeNode } from './organisation';
  import { backend, t } from './i18n/index.svelte';
  import type { HostState } from './monitor';

  let { servers, org, filtered, selected, collapsed, info, query, onOrganisation, onSelect,
    onToggleFavourite }: {
    servers: string[];
    org: Organisation;
    filtered: string[];
    selected: string;
    collapsed: boolean;
    query: string;
    info: (host: string) => HostState;
    onOrganisation: (next: Organisation | null) => void;
    onSelect: (host: string) => void;
    onToggleFavourite: (host: string) => void;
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
    commit(next, t('sidebar.error.create'));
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
    event.dataTransfer?.setData('text/plain', host);
    if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move';
  }

  function dragGroupStart(event: DragEvent, id: string) {
    dragGroup = id;
    dragAlias = '';
    event.dataTransfer?.setData('text/plain', id);
    if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move';
  }

  const dot = (host: string) => info(host).state;
</script>

{#if !collapsed}
  <p class="label fav-head" class:over={dropOver === '__fav__'}
    ondragover={e => { if (dragAlias) { e.preventDefault(); dropOver = '__fav__'; } }}
    ondragleave={() => { if (dropOver === '__fav__') dropOver = ''; }}
    ondrop={e => { e.preventDefault(); if (dragAlias) onToggleFavourite(dragAlias); endDrag(); }}>
    {t('sidebar.favourites')} · {favourites.length}
  </p>
  <div class="hosts favourites">
    {#each favourites as host (host)}
      {@render server(host, false)}
    {:else}
      {#if !searching}<small class="hint">{t('sidebar.favouritesHint')}</small>{/if}
    {/each}
  </div>

  <p class="label">{t('sidebar.groups')} · {org.groups.length}</p>
  <div class="tree" role="tree" aria-label={t('sidebar.groupsLabel')} tabindex="0" ondragend={endDrag}>
    {#if searching}
      <!-- While searching the tree is flattened so every match is visible at once. -->
      {#each filtered as host (host)}
        {@render server(host, false)}
      {/each}
    {:else}
      {#each view.roots as node (node.group.id)}
        {@render branch(node, 0)}
      {/each}
      <p class="label ungrouped-label">{t('sidebar.ungrouped')} · {view.ungrouped.length}</p>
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
        <button type="submit" disabled={!createName.trim()}>{t('sidebar.create')}</button>
        <button type="button" onclick={() => { creating = undefined; error = ''; }}>{t('app.cancel')}</button>
      </div>
    </form>
  {:else}
    <button class="add-group" onclick={() => { creating = null; createName = ''; error = ''; }}>{t('sidebar.addGroup')}</button>
  {/if}
  {#if error}<small class="error" role="alert">{backend(error)}</small>{/if}
{/if}

{#snippet server(host: string, draggable: boolean)}
  <button class:selected={selected === host} class="server" {draggable}
    onclick={() => onSelect(host)}
    ondragstart={e => dragServer(e, host)}>
    <i class:ok={dot(host) === 'ok'} class:locked={dot(host) === 'locked'} class:failed={dot(host) === 'offline'}></i>
    {host}
    <span class="star" class:on={isFavourite(org, host)} role="button" tabindex="0"
      title={isFavourite(org, host) ? t('sidebar.favouriteRemove') : t('sidebar.favouriteAdd')}
      onclick={e => { e.stopPropagation(); onToggleFavourite(host); }}
      onkeydown={e => { if (e.key === 'Enter') { e.stopPropagation(); onToggleFavourite(host); } }}>
      {isFavourite(org, host) ? '★' : '☆'}
    </span>
  </button>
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
      <button class="twist" class:open={open} aria-label={open ? t('sidebar.collapse') : t('sidebar.expand')}
        onclick={() => { folded[id] = !folded[id]; }}>▸</button>
      {#if renaming === id}
        <input class="rename" bind:value={renameDraft} maxlength="128" aria-label={t('sidebar.newGroupTitle')}
          onkeydown={e => { if (e.key === 'Enter') { e.preventDefault(); submitRename(); } if (e.key === 'Escape') renaming = null; }}
          onblur={submitRename} />
      {:else}
        <button class="name" title={groupPath(org.groups, id)} onclick={() => { folded[id] = !folded[id]; }}>
          {node.group.name}
          <small>{node.servers.length}</small>
        </button>
        <span class="tools">
          <button title={t('sidebar.nestedGroup')} onclick={() => { creating = id; createName = ''; }}>+</button>
          <button title={t('sidebar.rename')} onclick={() => { renaming = id; renameDraft = node.group.name; }}>✎</button>
          <button title={t('sidebar.deleteGroup')} onclick={() => commit(deleteGroup(org, id), '')}>×</button>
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

  button.server, .group {
    display: flex; align-items: center; gap: 8px; width: 100%; min-width: 0;
    border: 1px solid transparent; background: transparent; color: var(--text);
    text-align: left; font: inherit; border-radius: 9px; padding: 6px 8px; box-sizing: border-box;
  }
  button.server { cursor: pointer; }
  button.server.selected { background: var(--surface); border-color: var(--line); }
  button.server:hover, .group:hover { background: color-mix(in srgb, var(--surface) 60%, transparent); }

  .star { margin-left: auto; color: var(--muted-foreground); font-size: 12px; padding: 0 2px; cursor: pointer; }
  .star.on { color: var(--warning); }
  .fav-head { border-radius: 8px; padding: 4px 6px; }
  .fav-head.over { background: color-mix(in srgb, #d5b66a 25%, transparent); outline: 1px dashed #9c8248; }
  .group.over { background: color-mix(in srgb, var(--ring) 22%, transparent); outline: 1px dashed var(--ring); }

  .node { margin-bottom: 2px; }
  .twist { border: 0; background: transparent; color: var(--muted-foreground); padding: 0 4px; cursor: pointer; font-size: 11px; transition: transform .12s; }
  .twist.open { transform: rotate(90deg); }
  .group .name { flex: 1; border: 0; background: transparent; color: var(--text); font: inherit; font-weight: 600; text-align: left; cursor: pointer; padding: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .group .name small { color: var(--muted-foreground); font-weight: 400; margin-left: 4px; }
  .tools { display: none; gap: 2px; }
  .group:hover .tools { display: flex; }
  .tools button { border: 0; background: transparent; color: var(--muted-foreground); padding: 0 5px; cursor: pointer; font-size: 12px; border-radius: 6px; }
  .tools button:hover { color: var(--text); background: var(--surface); filter: none; }
  .group .rename { flex: 1; font: inherit; color: var(--text); background: var(--panel); border: 1px solid var(--ring); border-radius: 8px; padding: 2px 6px; min-width: 0; }
  .children { display: flex; flex-direction: column; gap: 2px; }

  .group-form { display: flex; flex-direction: column; gap: 6px; padding: 8px; border: 1px solid var(--line); border-radius: 12px; background: var(--surface); }
  .group-form .row { display: flex; gap: 6px; }
  .group-form button, .add-group { font-size: 11px; padding: 5px 10px; }
  .add-group { text-align: left; }
  .ungrouped-label { margin-top: 8px; }
</style>
