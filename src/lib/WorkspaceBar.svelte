<script lang="ts">
  import { Button } from '$lib/components/ui/button';
  import Dialog from './design/Dialog.svelte';
  import { t } from './i18n/index.svelte';
  import { workspaceHasSessions, workspaceNameMax, type Workspace } from './workspaces';

  let { items, active, available, storageError, moveSource, onSelect, onCreate, onRename, onDelete, onMove, onCancelMove }: {
    items: Workspace[];
    active: Workspace;
    available: boolean;
    storageError: boolean;
    moveSource: number | undefined;
    onSelect: (id: number) => void;
    onCreate: (name: string) => void;
    onRename: (id: number, name: string) => void;
    onDelete: (id: number, confirmed: boolean) => void;
    onMove: (destination: number) => void;
    onCancelMove: () => void;
  } = $props();

  let editor = $state<{ mode: 'create' } | { mode: 'rename' | 'delete'; workspace: Workspace } | null>(null);
  let name = $state('');
  let destination = $state<number | undefined>();
  const targets = $derived(moveSource === undefined ? [] : items.filter(workspace => workspace.id !== moveSource));
  const moveTo = $derived(targets.find(workspace => workspace.id === destination)?.id ?? targets[0]?.id);
  const formId = $props.id();
  const label = (workspace: Workspace) => workspace.name ?? t('workspaces.default');

  $effect(() => {
    if (!available) editor = null;
    if (moveSource === undefined) destination = undefined;
  });

  function edit(mode: 'create' | 'rename' | 'delete') {
    if (mode === 'delete' && !workspaceHasSessions(active)) {
      onDelete(active.id, false);
      return;
    }
    name = mode === 'rename' ? label(active) : '';
    editor = mode === 'create' ? { mode } : { mode, workspace: active };
  }

  function saveName(event: SubmitEvent) {
    event.preventDefault();
    if (!editor || !available || !name.trim()) return;
    if (editor.mode === 'create') onCreate(name);
    if (editor.mode === 'rename' && name.trim() !== label(editor.workspace)) onRename(editor.workspace.id, name);
    editor = null;
  }

  function deleteSelected() {
    if (editor?.mode === 'delete' && available) onDelete(editor.workspace.id, true);
    editor = null;
  }
</script>

<div class="workspace-bar">
  <label>
    {t('workspaces.label')}
    <select value={active.id} disabled={!available} onchange={event => onSelect(Number(event.currentTarget.value))}>
      {#each items as item (item.id)}<option value={item.id}>{label(item)}</option>{/each}
    </select>
  </label>
  <div class="workspace-actions">
    <Button variant="unstyled" class="fr-btn-workspace toolbar" disabled={!available}
      onclick={() => edit('create')}>{t('workspaces.create')}</Button>
    <Button variant="unstyled" class="fr-btn-workspace toolbar" disabled={!available}
      onclick={() => edit('rename')}>{t('workspaces.rename')}</Button>
    <Button variant="unstyled" class="fr-btn-workspace toolbar" disabled={!available}
      onclick={() => edit('delete')}>{t('workspaces.delete')}</Button>
  </div>
</div>
{#if storageError}<p class="storage-error" role="alert">{t('workspaces.storageError')}</p>{/if}

{#if available && editor?.mode === 'delete'}
  <Dialog title={t('workspaces.delete')} onClose={() => { editor = null; }}>
    <p class="strong">{t('workspaces.deletePrompt', { name: label(editor.workspace) })}</p>
    <p>{t('workspaces.deleteSessions')}</p>
    {#snippet footer()}
      <Button variant="unstyled" class="fr-btn-workspace" onclick={() => { editor = null; }}>{t('app.cancel')}</Button>
      <Button variant="unstyled" class="fr-btn-workspace active" onclick={deleteSelected}>{t('workspaces.delete')}</Button>
    {/snippet}
  </Dialog>
{:else if available && editor}
  <Dialog title={t(editor.mode === 'create' ? 'workspaces.create' : 'workspaces.rename')} onClose={() => { editor = null; }}>
    <form id={formId} onsubmit={saveName}>
      <label class="dialog-field">
        {t('workspaces.name')}
        <input bind:value={name} maxlength={workspaceNameMax} required />
      </label>
    </form>
    {#snippet footer()}
      <Button variant="unstyled" class="fr-btn-workspace" onclick={() => { editor = null; }}>{t('app.cancel')}</Button>
      <Button type="submit" form={formId} variant="unstyled" class="fr-btn-workspace active"
        disabled={!name.trim()}>{t('app.save')}</Button>
    {/snippet}
  </Dialog>
{/if}

{#if available && moveSource !== undefined}
  <Dialog title={t('workspaces.move')} onClose={onCancelMove}>
    <label class="dialog-field">
      {t('workspaces.destination')}
      <select value={moveTo} onchange={event => { destination = Number(event.currentTarget.value); }}>
        {#each targets as target (target.id)}<option value={target.id}>{label(target)}</option>{/each}
      </select>
    </label>
    {#snippet footer()}
      <Button variant="unstyled" class="fr-btn-workspace" onclick={onCancelMove}>{t('app.cancel')}</Button>
      <Button variant="unstyled" class="fr-btn-workspace active" disabled={moveTo === undefined}
        onclick={() => { if (moveTo !== undefined) onMove(moveTo); }}>{t('workspaces.move')}</Button>
    {/snippet}
  </Dialog>
{/if}

<style>
  .workspace-bar, .workspace-actions, .workspace-bar label {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .workspace-bar { margin-bottom: 12px; }
  label { color: var(--muted-foreground); font-size: 12px; }
  select, input {
    font: inherit;
    min-width: 0;
    color: var(--text);
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: 9px;
    padding: 5px 8px;
  }
  .workspace-bar select { max-width: min(230px, 100%); }
  .dialog-field { display: flex; flex-direction: column; gap: 6px; }
  .storage-error { color: var(--error); margin: 0 0 12px; }
</style>
