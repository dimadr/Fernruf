<script lang="ts">
  import { checkRecordCount } from './organisation';
  import { needsSyncRecovery, type View, type Choice } from './sync-view';
  import type { WorkspaceSnapshot } from './workspaces';
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
  import { joinDirectory, parentDirectory } from './backup-path';
  import { Button } from '$lib/components/ui/button';
  import AppLockPanel from './AppLockPanel.svelte';
  import AppearanceSettings from './AppearanceSettings.svelte';
  import { backend, t } from './i18n/index.svelte';

  type Profile = { id: string; alias: string; group?: string };
  type Group = { id: string; name: string; parent?: string | null };
  type SyncedState = { profiles: Profile[]; groups: Group[]; favourites?: string[]; settings: Record<string, unknown>; workspaces?: WorkspaceSnapshot };
  type Conflict = {
    id: string; kind: string; title: string; local: unknown; remote: unknown;
    local_deleted: boolean; remote_deleted: boolean; detected_at: number;
  };
  type SyncStatus = {
    state_token: string | null;
    enabled: boolean; configured: boolean; host: string;
    remote_path: string; device_id: string; passphrase_cached: boolean;
    new_passphrase_minimum: number;
    last_success: number | null; last_revision: number | null; last_error: string | null;
    conflicts: Conflict[]; state: SyncedState;
  };
  type SyncOutcome = { published: boolean; status: SyncStatus };
  type LocalInput = {
    authoritative: boolean;
    profiles: { alias: string; group: string | null }[];
    groups: { id: string; name: string; parent?: string }[];
    favourites: string[];
    discovered: string[];
    settings: Record<string, unknown>;
    workspaces?: WorkspaceSnapshot;
  };
  type Dashboard = {
    ready: boolean;
    stateToken: string | null;
    hasOrganisationReceipt: boolean;
    workspaces?: WorkspaceSnapshot;
    syncWorkspaces?: WorkspaceSnapshot;
    pendingWorkspaces?: { snapshot: WorkspaceSnapshot; source: 'backup' | 'sync' };
    canReplaceWorkspaces: boolean;
    profiles: { alias: string; group: string | null }[];
    groups: { id: string; name: string; parent?: string }[];
    favourites: string[];
    discovered: string[];
    settings: Record<string, unknown>;
  };

  type PreviewFile = { path: string; bytes: number; exists: boolean; blocked?: string };
  type PreviewKey = {
    path: string; bytes: number; has_public: boolean;
    exists: boolean; public_exists: boolean; blocked?: string;
  };
  type BackupPreview = {
    token: string; created_at: number; app_version: string;
    profiles: string[]; groups: Group[]; settings: string[];
    config: PreviewFile[]; keys: PreviewKey[]; workspaces?: (string | null)[] | null;
  };
  type BackupExportResult = {
    path: string; bytes: number; profiles: number; groups: number;
    settings: number;
  };
  type BackupImportResult = {
    cleanup_pending: boolean;
    profiles: { alias: string; group?: string }[];
    groups: { id?: string; name: string; parent?: string | null }[];
    favourites: string[];
    settings: Record<string, unknown>;
    workspaces?: WorkspaceSnapshot | null;
    written: string[]; keys_written: string[];
    journal: { path: string; action: string }[];
  };
  type ImportSelection = {
    profiles: string[]; group_ids: string[]; settings: string[];
    config: string[]; keys: string[]; workspaces: boolean;
  };

  let { syncView, locked, dashboard, apply, applyImport, onWorkspaceDecision, appearanceColor, onColor, busy = $bindable(false) }: {
    syncView: () => View;
    locked: boolean;
    dashboard: Dashboard;
    apply: (state: SyncedState, token: string | null, recovering?: boolean, choice?: Choice,
      submitted?: WorkspaceSnapshot, exchangeBase?: View) => boolean;
    applyImport: (result: BackupImportResult, completed: Set<string>) => void;
    onWorkspaceDecision: (replace: boolean) => void;
    busy?: boolean;
    // Цвет левой панели — локальная настройка; хранит страница, чтобы применить его сразу.
    appearanceColor: string | null;
    onColor: (next: string | null) => void;
  } = $props();

  let enabled = $state(false);
  let host = $state('');
  let remotePath = $state('');
  let passphrase = $state('');
  let changingPassphrase = $state(false);
  let newPassphrase = $state('');
  let confirmPassphrase = $state('');
  let status = $state<SyncStatus>();
  const passphraseMinimum = $derived(status?.new_passphrase_minimum);
  const canChangePassphrase = $derived(passphraseMinimum !== undefined
    && [...newPassphrase].length >= passphraseMinimum
    && newPassphrase === confirmPassphrase);
  let message = $state('');
  let error = $state('');
  let loaded = $state(false);
  let viewConflict = $state(false);

  function config() {
    return { enabled, host, remote_path: remotePath.trim() };
  }

  function local(): LocalInput {
    return {
      authoritative: dashboard.ready,
      profiles: dashboard.profiles,
      groups: dashboard.groups,
      favourites: dashboard.favourites,
      discovered: dashboard.discovered,
      settings: dashboard.settings,
      workspaces: dashboard.syncWorkspaces
    };
  }

  function fill(next: SyncStatus) {
    enabled = next.enabled;
    host = next.host;
    remotePath = next.remote_path;
  }

  function saved(value: SyncStatus) {
    const {enabled,host,remote_path}=value;
    return {enabled,host,remote_path};
  }

  let dirty = $derived(!status || JSON.stringify(config()) !== JSON.stringify(saved(status)));
  let pendingExchange: { token: string | null; base: View; workspaces?: WorkspaceSnapshot } | undefined;
  function applyExchange(value: SyncStatus, base: View, workspaces?: WorkspaceSnapshot) {
    pendingExchange = { token: value.state_token, base, workspaces };
    viewConflict = !apply(value.state, value.state_token, false, undefined, workspaces, base);
    if (!viewConflict) pendingExchange = undefined;
    return !viewConflict;
  }

  function restore(value: SyncStatus, choice?: Choice) {
    if (dashboard.ready && needsSyncRecovery(value.state_token, dashboard.stateToken, dashboard.hasOrganisationReceipt)) {
      const pending = pendingExchange?.token === value.state_token ? pendingExchange : undefined;
      viewConflict = !apply(value.state, value.state_token, true, choice, pending?.workspaces, pending?.base);
      if (!viewConflict) pendingExchange = undefined;
    }
  }

  async function reload(initial = false) {
    try {
      const next = await invoke<SyncStatus>('sync_status');
      status = next;
      if (initial || !loaded || dirty) fill(next);
      loaded = true;
      restore(next);
      if (next.last_error && !error) error = next.last_error;
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    busy = true;
    void reload(true).finally(() => busy = false);
  });
  // Версия берётся из package.json на сборке, чтобы badge не отставал от релиза.
  const version = __APP_VERSION__;

  async function save() {
    busy = true; error = ''; message = '';
    try {
      status = await invoke<SyncStatus>('sync_save_config', { config: config(), expected: saved(status!) });
      fill(status);
      passphrase = '';
      clearPassphraseChange();
      message = t(status.enabled ? 'settings.syncEnabled' : 'settings.saved');
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function test() {
    busy = true; error = ''; message = '';
    try {
      const result = await invoke<{ container_size: number | null; container_exists: boolean }>(
        'sync_test_connection', { config: config() });
      message = result.container_exists
        ? t('settings.testFound', { bytes: result.container_size ?? 0 })
        : t('settings.testMissing');
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function syncNow(changePassphrase = false) {
    busy = true; error = ''; message = '';
    try {
      if (!status || dirty || !dashboard.ready || dashboard.pendingWorkspaces || backupBusy) return;
      if (needsSyncRecovery(status.state_token, dashboard.stateToken, dashboard.hasOrganisationReceipt)) {
        restore(status);
        if (!viewConflict) message = t('settings.restored');
        return;
      }
      if (changePassphrase && !canChangePassphrase) return;
      await publish(status, changePassphrase ? newPassphrase : null);
    } catch (e) {
      error = String(e);
      await reload();
    } finally { busy = false; }
  }

  function clearPassphraseChange() {
    changingPassphrase = false;
    newPassphrase = '';
    confirmPassphrase = '';
  }

  async function publish(previous: SyncStatus, replacement: string | null = null) {
    if (!dashboard.ready || viewConflict || needsSyncRecovery(previous.state_token, dashboard.stateToken, dashboard.hasOrganisationReceipt)) {
      throw Error(t('page.twoWindows'));
    }
    const base = syncView();
    const snapshot = local();
    checkRecordCount(snapshot.profiles.length + snapshot.groups.length + snapshot.favourites.length +
      Object.keys(snapshot.settings).length + Number(!!snapshot.workspaces));
    const args = {local: snapshot, passphrase: passphrase || null, newPassphrase: replacement,
      config: saved(previous), stateToken: previous.state_token};
    passphrase = '';
    if (replacement !== null) clearPassphraseChange();
    const outcome = await invoke<SyncOutcome>('sync_now', args);
    status = outcome.status;
    if (replacement !== null) {
      message = t('settings.passphraseChanged');
      return;
    }
    if (!applyExchange(status, base, snapshot.workspaces)) return;
    message = t(outcome.published ? 'settings.published' : 'settings.notPublished');
    if (status.conflicts.length) message += '. ' + t('settings.conflictsCount', { count: status.conflicts.length });
  }

  function syncError(text: string) {
    if (text === 'sync_record_limit' || text === 'Error: sync_record_limit') return t('settings.syncRecordLimit');
    if (text === 'sync_new_passphrase_too_short' && passphraseMinimum !== undefined) {
      return t('settings.newPassphraseMinimum', { count: passphraseMinimum });
    }
    if (text === 'sync_rotation_container_missing') return t('settings.rotationContainerMissing');
    return backend(text);
  }

  async function resolve(conflict: Conflict, useRemote: boolean) {
    if (!status || !dashboard.ready || viewConflict || needsSyncRecovery(status.state_token, dashboard.stateToken, dashboard.hasOrganisationReceipt) || dashboard.pendingWorkspaces || backupBusy) return;
    busy = true; error = ''; message = '';
    try {
      const base = syncView();
      const submitted = dashboard.syncWorkspaces;
      const next = await invoke<SyncStatus>('sync_resolve_conflict', {
        id: conflict.id, useRemote, config: saved(status!), stateToken: dashboard.stateToken
      });
      status = next;
      if (!applyExchange(next, base, submitted)) return;
      if (useRemote) message = t('settings.tookRemote');
      else await publish(next);
    } catch (e) { error = String(e); await reload(); }
    finally { busy = false; }
  }

  async function forget() {
    try {
      await invoke('sync_forget_passphrase');
      passphrase = '';
      clearPassphraseChange();
      if (status) status = { ...status, passphrase_cached: false };
      message = t('settings.forgotten');
    } catch (e) { error = String(e); }
  }

  function when(at: number | null | undefined) {
    return at ? new Date(at * 1000).toLocaleString() : '—';
  }

  function describe(value: unknown, deleted: boolean) {
    if (deleted) return t('app.deleted');
    if (value === null || value === undefined) return '—';
    const object = value as Record<string, unknown>;
    if (typeof object.alias === 'string') return typeof object.group === 'string' ? object.alias + ' · ' + t('settings.inGroup') : object.alias;
    if (typeof object.name === 'string') return typeof object.parent === 'string' ? object.name + ' → ' + t('settings.nested') : object.name;
    if (typeof object.key === 'string') return `${object.key}: ${JSON.stringify(object.value)}`;
    return JSON.stringify(value);
  }

  function defaultBackupPath() {
    const now = new Date();
    const pad = (value: number) => String(value).padStart(2, '0');
    return `~/fernruf-backup-${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}.fernbackup`;
  }

  const LAST_BACKUP_DIRECTORY = 'fernruf.backup.lastDirectory';

  function rememberedDirectory() {
    try {
      return localStorage.getItem(LAST_BACKUP_DIRECTORY) ?? '';
    } catch {
      return '';
    }
  }

  function rememberDirectory(path: string) {
    const directory = parentDirectory(path);
    if (!directory) return;
    try {
      localStorage.setItem(LAST_BACKUP_DIRECTORY, directory);
    } catch {
      // Storage can be unavailable in restricted webviews.
    }
  }

  function suggestedExportPath() {
    const directory = rememberedDirectory();
    if (!directory) return undefined;
    return joinDirectory(directory, defaultBackupPath().split('/').pop()!);
  }

  async function chooseExportPath() {
    exportError = '';
    try {
      const current = backupPath.trim();
      const selected = await saveDialog({
        title: t('settings.exportTitle'),
        defaultPath: current && !current.startsWith('~/') ? current : suggestedExportPath(),
        filters: [{ name: t('settings.backupFilter'), extensions: ['fernbackup'] }],
        canCreateDirectories: true
      });
      if (selected) {
        backupPath = selected;
        rememberDirectory(selected);
      }
    } catch (e) {
      exportError = String(e);
    }
  }

  function setImportPath(value: string) {
    if (pendingImport || backupBusy) return;
    const token = preview?.token;
    importPath = value;
    checkedPath = '';
    preview = undefined;
    previewSelection = { profiles: [], group_ids: [], settings: [], config: [], keys: [], workspaces: false };
    overwriteConfig = overwriteKeys = false;
    completedImportSections.clear();
    importMessage = importError = '';
    if (token) {
      void invoke('backup_discard_preview', { token }).catch(e => {
        if (!locked && !preview) importError = String(e);
      });
    }
  }

  async function chooseImportPath() {
    importError = '';
    try {
      const selected = await openDialog({
        title: t('settings.importTitle'),
        multiple: false,
        directory: false,
        defaultPath: rememberedDirectory() || undefined,
        filters: [{ name: t('settings.backupFilter'), extensions: ['fernbackup'] }]
      });
      if (typeof selected === 'string') {
        setImportPath(selected);
        rememberDirectory(selected);
      }
    } catch (e) {
      importError = String(e);
    }
  }

  function bytes(value: number) {
    return t(value < 1024 ? 'settings.bytes' : 'settings.kib', { n: value < 1024 ? value : (value / 1024).toFixed(1) });
  }

  function toggle(list: string[], value: string) {
    return list.includes(value) ? list.filter(item => item !== value) : [...list, value];
  }

  let backupPath = $state(defaultBackupPath());
  let backupPassphrase = $state('');
  let backupConfirmation = $state('');
  let backupBusy = $state(false);
  let exportMessage = $state('');
  let exportError = $state('');
  let importPath = $state('');
  let checkedPath = $state('');
  let importPassphrase = $state('');
  let recoveryStatus = $state('');
  async function recoverSshFiles() {
    backupBusy = true;
    recoveryStatus = '';
    try {
      await invoke('backup_reconcile');
      recoveryStatus = t('settings.recoveryDone');
    } catch (error) {
      recoveryStatus = String(error);
    } finally {
      backupBusy = false;
    }
  }
  $effect(() => {
    if (locked) {
      passphrase = '';
      clearPassphraseChange();
      backupPassphrase = '';
      backupConfirmation = '';
      importPassphrase = '';
    }
  });
  let preview = $state<BackupPreview>();
  let pendingImport = $state.raw<BackupImportResult>();
  const completedImportSections = new Set<string>();
  let previewSelection = $state<ImportSelection>({ profiles: [], group_ids: [], settings: [], config: [], keys: [], workspaces: false });
  let overwriteConfig = $state(false);
  let overwriteKeys = $state(false);
  let importMessage = $state('');
  let importError = $state('');

  let configConflicts = $derived(preview
    ? preview.config.filter(file => previewSelection.config.includes(file.path) && file.exists)
    : []);
  let keyConflicts = $derived(preview
    ? preview.keys.filter(key => previewSelection.keys.includes(key.path) && (key.exists || key.public_exists))
    : []);
  let selectionCount = $derived(
    previewSelection.profiles.length + previewSelection.group_ids.length + previewSelection.settings.length
    + previewSelection.config.length + previewSelection.keys.length + Number(previewSelection.workspaces)
  );

  async function doExport() {
    backupBusy = true;
    exportError = '';
    exportMessage = '';
    try {
      const result = await invoke<BackupExportResult>('backup_export', {
        request: {
          path: backupPath.trim(),
          passphrase: backupPassphrase,
          confirmation: backupConfirmation,
          profiles: dashboard.profiles,
          groups: dashboard.groups,
          favourites: dashboard.favourites,
          settings: dashboard.settings,
          workspaces: dashboard.workspaces
        }
      });
      exportMessage = t('settings.archiveCreated', { path: result.path, bytes: bytes(result.bytes), profiles: result.profiles });
      rememberDirectory(result.path);
      backupPassphrase = '';
      backupConfirmation = '';
    } catch (e) {
      exportError = String(e);
    } finally {
      backupBusy = false;
    }
  }

  async function inspectArchive() {
    if (pendingImport || backupBusy) return;
    setImportPath(importPath);
    backupBusy = true;
    importError = '';
    importMessage = '';
    preview = undefined;
    pendingImport = undefined;
    completedImportSections.clear();
    try {
      const next = await invoke<BackupPreview>('backup_preview', {
        path: importPath.trim(), passphrase: importPassphrase
      });
      rememberDirectory(importPath);
      checkedPath = importPath;
      preview = next;
      previewSelection = {
        profiles: [...next.profiles],
        group_ids: next.groups.map(group => group.id),
        workspaces: false,
        settings: [...next.settings],
        config: [],
        keys: []
      };
      overwriteConfig = false;
      overwriteKeys = false;
      importMessage = t('settings.archiveOf', { when: new Date(next.created_at * 1000).toLocaleString(), version: next.app_version });
    } catch (e) {
      importError = String(e);
    } finally {
      backupBusy = false;
    }
  }

  async function runImport() {
    if (!preview || checkedPath !== importPath || busy || backupBusy || (!pendingImport && previewSelection.workspaces && dashboard.pendingWorkspaces)) return;
    backupBusy = true;
    importError = '';
    importMessage = '';
    try {
      const result = pendingImport ?? await invoke<BackupImportResult>('backup_import', {
        token: preview.token,
        selection: previewSelection,
        overwriteConfig,
        overwriteKeys
      });
      pendingImport = result;
      applyImport(result, completedImportSections);
      importMessage = t('settings.imported', { profiles: result.profiles.length, groups: result.groups.length, files: result.written.length, keys: result.keys_written.length, journal: result.journal.length });
      if (result.cleanup_pending) importMessage += ' ' + t('settings.cleanupPending');
      preview = undefined;
      pendingImport = undefined;
      completedImportSections.clear();
      importPassphrase = '';
    } catch (e) {
      importError = String(e);
    } finally {
      backupBusy = false;
    }
  }
</script>

<section class="settings" aria-label={t('settings.title')}>
  <AppearanceSettings color={appearanceColor} onChange={onColor} />

  <AppLockPanel {locked} />

  {#if dashboard.pendingWorkspaces}
    <article class="card">
      <h2>{t(dashboard.pendingWorkspaces.source === 'sync' ? 'settings.syncedWorkspaces' : 'settings.backupWorkspaces')}</h2>
      <p class="note">{dashboard.pendingWorkspaces.snapshot.items.map(item => item.name ?? t('workspaces.default')).join(', ')}</p>
      <p class="warning">{t('settings.replaceWorkspacesHint')}</p>
      {#if !dashboard.canReplaceWorkspaces}
        <p class="note">{t('settings.closeRuntimeTabs')}</p>
      {/if}
      <div class="actions">
        <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action fr-btn-primary"
          disabled={busy || backupBusy || !dashboard.canReplaceWorkspaces} onclick={() => onWorkspaceDecision(true)}>{t('settings.replaceWorkspaces')}</Button>
        <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action"
          disabled={busy || backupBusy} onclick={() => onWorkspaceDecision(false)}>{t('settings.keepWorkspaces')}</Button>
      </div>
    </article>
  {/if}

  <article class="card">
    <div class="head">
      <div>
        <h2>{t('settings.sync')}</h2>
        <small>{t('settings.syncHint')}</small>
      </div>
      <span class="badge" class:on={status?.enabled}>
        {status?.enabled ? t('settings.enabled') : t('settings.disabled')}
      </span>
    </div>

    <div class="grid">
      <label class="wide">
        <span class="check">
          <input disabled={busy} type="checkbox" bind:checked={enabled} />
          {t('settings.syncEnable')}
        </span>
      </label>
      <label>{t('nav.aliasPlaceholder')}
        <select disabled={busy} bind:value={host}>
          <option value=""></option>
          {#each dashboard.discovered as alias}<option value={alias}>{alias}</option>{/each}
        </select>
      </label>
      <label class="wide">{t('settings.remotePath')}
        <input disabled={busy} bind:value={remotePath} placeholder="/home/user/.fernruf/sync.bin"
          autocomplete="off" spellcheck="false" />
      </label>
      <label class="wide">{t('settings.passphrase')}
        <input disabled={busy} type="password" bind:value={passphrase} autocomplete="new-password" spellcheck="false"
          placeholder={status?.passphrase_cached ? t('settings.passphraseCached') : t('settings.passphraseEnter')} />
        {#if passphraseMinimum !== undefined}
          <small>{t('settings.newPassphraseMinimum', { count: passphraseMinimum })}</small>
        {/if}
      </label>
      {#if status?.enabled && !dirty}
        <label class="wide">
          <span class="check">
            <input disabled={busy} type="checkbox" checked={changingPassphrase}
              onchange={(event) => {
                if (event.currentTarget.checked) changingPassphrase = true;
                else clearPassphraseChange();
              }} />
            {t('settings.changePassphrase')}
          </span>
        </label>
        {#if changingPassphrase}
          <label>{t('settings.newPassphrase')}
            <input disabled={busy} type="password" bind:value={newPassphrase} autocomplete="new-password" spellcheck="false" />
          </label>
          <label>{t('settings.confirmNewPassphrase')}
            <input disabled={busy} type="password" bind:value={confirmPassphrase} autocomplete="new-password" spellcheck="false" />
          </label>
        {/if}
      {/if}
    </div>

    <div class="note">
      {t('settings.note')}
    </div>

    {#if !dashboard.ready}
      <p class="warning" role="status">{t('settings.waitList')}</p>
    {/if}

    <div class="actions">
      <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={busy || !dashboard.discovered.includes(host) || !remotePath} onclick={test}>{t('settings.test')}</Button>
      <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={busy || !loaded} onclick={save}>{t('app.save')}</Button>
      {#if changingPassphrase && status?.enabled && !dirty}
        <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action fr-btn-primary" disabled={busy || backupBusy || !!dashboard.pendingWorkspaces || viewConflict || !dashboard.ready || !canChangePassphrase} onclick={() => syncNow(true)}>
          {busy ? t('app.working') : t('settings.changePassphrase')}
        </Button>
      {:else}
        <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action fr-btn-primary" disabled={busy || backupBusy || !!dashboard.pendingWorkspaces || viewConflict || dirty || !status?.enabled || !dashboard.ready} onclick={() => syncNow()}>
          {busy ? t('app.working') : t('settings.syncNow')}
        </Button>
      {/if}
      {#if status?.passphrase_cached}
        <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={busy} onclick={forget}>{t('settings.forget')}</Button>
      {/if}
    </div>

    {#if viewConflict && status}
      <p class="warning" role="alert">{t('settings.conflictPrompt')}</p>
      <div class="actions">
        <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={busy} onclick={() => restore(status!, 'local')}>{t('settings.fromWindow')}</Button>
        <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={busy} onclick={() => restore(status!, 'saved')}>{t('settings.fromSaved')}</Button>
      </div>
    {/if}
    {#if message}<p class="ok" role="status">{message}</p>{/if}
    {#if error}<p class="error" role="alert">{syncError(error)}</p>{/if}

    <dl class="summary">
      <dt>{t('settings.lastSync')}</dt><dd>{when(status?.last_success)}</dd>
      <dt>{t('settings.lastRevision')}</dt><dd>{status?.last_revision ?? '—'}</dd>
      <dt>{t('settings.device')}</dt><dd class="mono">{status?.device_id ?? '—'}</dd>
      {#if status?.last_error}
        <dt>{t('settings.lastError')}</dt><dd class="error">{backend(status.last_error)}</dd>
      {/if}
    </dl>
  </article>

  <article class="card">
    <div class="head">
      <div>
        <h2>{t('settings.conflicts')}</h2>
        <small>{t('settings.conflictsHint')}</small>
      </div>
      <span class="badge" class:on={status?.conflicts.length}>{status?.conflicts.length ?? 0}</span>
    </div>
    {#if status?.conflicts.length}
      <div class="conflicts">
        {#each status.conflicts as conflict (conflict.id)}
          <div class="conflict">
            <div class="conflict-title">
              <strong>{conflict.kind === 'workspaces' ? t('workspaces.label') : conflict.title}</strong>
              <small>{conflict.kind === 'workspaces' ? when(conflict.detected_at) : conflict.kind + ' · ' + when(conflict.detected_at)}</small>
            </div>
            <div class="sides">
              {#each [{ label: 'app.local', value: conflict.local, deleted: conflict.local_deleted },
                { label: 'app.onServer', value: conflict.remote, deleted: conflict.remote_deleted }] as side}
                <div>
                  {#if conflict.kind === 'workspaces'}
                    <details>
                      <summary>{t(side.label as 'app.local' | 'app.onServer')}</summary>
                      <pre class="layout-preview">{JSON.stringify(side.value, null, 2)}</pre>
                    </details>
                  {:else}
                    <small>{t(side.label as 'app.local' | 'app.onServer')}</small>
                    <p>{describe(side.value, side.deleted)}</p>
                  {/if}
                </div>
              {/each}
            </div>
            <div class="actions">
              <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={busy || backupBusy || !!dashboard.pendingWorkspaces || dirty || !status?.enabled || !dashboard.ready || dashboard.stateToken !== status?.state_token} onclick={() => resolve(conflict, false)}>{t('settings.keepLocal')}</Button>
              <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={busy || backupBusy || !!dashboard.pendingWorkspaces || dirty || !status?.enabled || !dashboard.ready || dashboard.stateToken !== status?.state_token} onclick={() => resolve(conflict, true)}>{t('settings.takeRemote')}</Button>
            </div>
          </div>
        {/each}
      </div>
    {:else}
      <p class="empty">{t('settings.noConflicts')}</p>
    {/if}
  </article>

  <article class="card">
    <div class="head">
      <div>
        <h2>{t('settings.backup')}</h2>
        <small>{t('settings.backupHint')}</small>
      </div>
      <span class="badge">Fernruf {version}</span>
    </div>

    <Button type="button" disabled={busy || backupBusy} onclick={recoverSshFiles}>{t('settings.recoverSsh')}</Button>
    {#if recoveryStatus}<p role="status">{recoveryStatus}</p>{/if}
    <h3>{t('settings.export')}</h3>
    <div class="grid">
      <label class="wide">{t('settings.archivePath')}
        <div class="path-row">
          <input disabled={backupBusy} bind:value={backupPath} placeholder="~/fernruf-backup.fernbackup"
            autocomplete="off" spellcheck="false" />
          <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action fr-btn-settings-path" disabled={backupBusy || busy} onclick={chooseExportPath}>{t('settings.choose')}</Button>
        </div>
      </label>
      <label class="wide">{t('settings.backupPassphrase')}
        <input disabled={backupBusy} type="password" bind:value={backupPassphrase}
          autocomplete="new-password" spellcheck="false" />
      </label>
      <label class="wide">{t('settings.repeatPassphrase')}
        <input disabled={backupBusy} type="password" bind:value={backupConfirmation}
          autocomplete="new-password" spellcheck="false" />
      </label>
    </div>

    <div class="actions">
      <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action fr-btn-primary" disabled={backupBusy || busy || !dashboard.workspaces || !backupPath.trim() || backupPassphrase.length < 20 || backupPassphrase !== backupConfirmation} onclick={doExport}>
        {backupBusy ? t('app.working') : t('settings.exportAction')}
      </Button>
    </div>
    {#if exportMessage}<p class="ok" role="status">{exportMessage}</p>{/if}
    {#if exportError}<p class="error" role="alert">{backend(exportError)}</p>{/if}

    <h3>{t('settings.import')}</h3>
    <div class="grid">
      <label class="wide">{t('settings.archiveInput')}
        <div class="path-row">
          <input disabled={backupBusy || !!pendingImport} value={importPath} oninput={e => setImportPath(e.currentTarget.value)} placeholder="~/fernruf-backup.fernbackup"
            autocomplete="off" spellcheck="false" />
          <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action fr-btn-settings-path" disabled={backupBusy || busy || !!pendingImport} onclick={chooseImportPath}>{t('settings.choose')}</Button>
        </div>
      </label>
      <label class="wide">{t('settings.passphrase')}
        <input disabled={backupBusy} type="password" bind:value={importPassphrase}
          autocomplete="current-password" spellcheck="false" />
      </label>
    </div>
    <div class="actions">
      <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action" disabled={backupBusy || busy || !!pendingImport || !importPath.trim() || importPassphrase.length < 20} onclick={inspectArchive}>
        {t('settings.checkArchive')}
      </Button>
    </div>
    {#if importMessage}<p class="ok" role="status">{importMessage}</p>{/if}
    {#if importError}<p class="error" role="alert">{backend(importError)}</p>{/if}

    {#if preview}
      <div class="preview">
        <p class="note">{checkedPath} · {t('settings.importPick')}</p>
        {#if preview.workspaces?.length}
          <label class="check">
            <input disabled={!!pendingImport || backupBusy || !!dashboard.pendingWorkspaces} type="checkbox" bind:checked={previewSelection.workspaces} />
            {t('settings.queueWorkspaces')}
          </label>
          <p class="note">{preview.workspaces.map(name => name ?? t('workspaces.default')).join(', ')}</p>
        {/if}
        <div class="preview-grid">
          <section>
            <h4>{t('settings.profiles', { count: preview.profiles.length })}</h4>
            {#if preview.profiles.length}
              {#each preview.profiles as name (name)}
                <label class="pick">
                  <input disabled={!!pendingImport || backupBusy} type="checkbox"
                    checked={previewSelection.profiles.includes(name)}
                    onchange={() => previewSelection.profiles = toggle(previewSelection.profiles, name)} />
                  <span class="mono">{name}</span>
                </label>
              {/each}
            {:else}<p class="empty">{t('app.none')}</p>{/if}
          </section>

          {#if preview.groups.length}
            <section>
              <h4>{t('sidebar.groupsLabel')}</h4>
              {#each preview.groups as group (group.id)}
                <label class="pick">
                  <input disabled={!!pendingImport || backupBusy} type="checkbox"
                    checked={previewSelection.group_ids.includes(group.id)}
                    onchange={() => previewSelection.group_ids = toggle(previewSelection.group_ids, group.id)} />
                  <span>{preview.groups.find(parent => parent.id === group.parent)?.name ?? ''}{group.parent ? ' / ' : ''}{group.name}</span>
                </label>
              {/each}
            </section>
          {/if}

          <section>
            <h4>{t('settings.settingsCount', { count: preview.settings.length })}</h4>
            {#if preview.settings.length}
              {#each preview.settings as name (name)}
                <label class="pick">
                  <input disabled={!!pendingImport || backupBusy} type="checkbox"
                    checked={previewSelection.settings.includes(name)}
                    onchange={() => previewSelection.settings = toggle(previewSelection.settings, name)} />
                  <span class="mono">{name}</span>
                </label>
              {/each}
            {:else}<p class="empty">{t('app.none')}</p>{/if}
          </section>

          {#if preview.config.length}
          <section>
            <h4>SSH config ({preview.config.length})</h4>
            {#if preview.config.length}
              {#each preview.config as file (file.path)}
                <label class="pick" class:blocked={!!file.blocked}>
                  <input disabled={!!pendingImport || backupBusy || !!file.blocked} type="checkbox"
                    checked={previewSelection.config.includes(file.path)}
                    onchange={() => previewSelection.config = toggle(previewSelection.config, file.path)} />
                  <span class="mono">{file.path}</span>
                  <small>{bytes(file.bytes)}{file.exists ? ' · ' + t('app.exists') : ''}{file.blocked ? ` · ${backend(file.blocked)}` : ''}</small>
                </label>
              {/each}
            {:else}<p class="empty">{t('app.none')}</p>{/if}
          </section>
          {/if}

          {#if preview.keys.length}
          <section>
            <h4>{t('settings.sshKeys', { count: preview.keys.length })}</h4>
            {#if preview.keys.length}
              {#each preview.keys as key (key.path)}
                <label class="pick" class:blocked={!!key.blocked}>
                  <input disabled={!!pendingImport || backupBusy || !!key.blocked} type="checkbox"
                    checked={previewSelection.keys.includes(key.path)}
                    onchange={() => previewSelection.keys = toggle(previewSelection.keys, key.path)} />
                  <span class="mono">{key.path}</span>
                  <small>{bytes(key.bytes)}{key.has_public ? ' · + .pub' : ''}{key.exists || key.public_exists ? ' · ' + t('app.exists') : ''}{key.blocked ? ` · ${backend(key.blocked)}` : ''}</small>
                </label>
              {/each}
            {:else}<p class="empty">{t('app.none')}</p>{/if}
          </section>
          {/if}
        </div>

        {#if configConflicts.length || keyConflicts.length}
          <p class="warning" role="alert">{t('settings.matchingFiles', { files: [...configConflicts.map(file => file.path), ...keyConflicts.map(key => key.path)].join(', ') })}</p>
          {#if configConflicts.length}
            <label class="check">
              <input disabled={!!pendingImport || backupBusy} type="checkbox" bind:checked={overwriteConfig} />
              {t('settings.overwriteConfig')}
            </label>
          {/if}
          {#if keyConflicts.length}
            <label class="check">
              <input disabled={!!pendingImport || backupBusy} type="checkbox" bind:checked={overwriteKeys} />
              {t('settings.overwriteKeys')}
            </label>
          {/if}
        {/if}

        <div class="actions">
          <Button type="button" variant="unstyled" class="fr-btn-settings fr-btn-controls fr-btn-settings-action fr-btn-primary" disabled={backupBusy || busy || (!pendingImport && ((previewSelection.workspaces && !!dashboard.pendingWorkspaces) || selectionCount === 0 || (configConflicts.length > 0 && !overwriteConfig) || (keyConflicts.length > 0 && !overwriteKeys)))} onclick={runImport}>
            {backupBusy ? t('app.working') : t('settings.importSelected')}
          </Button>
        </div>
      </div>
    {/if}
  </article>
</section>

<style>
  .layout-preview { max-height:16rem; overflow:auto; font-size:11px; }
  .settings { flex:1; min-height:0; overflow-y:auto; display:grid; gap:16px; align-content:start; }
  .card { padding:20px; background:var(--panel); border:1px solid var(--line); border-radius:18px; }
  .head { display:flex; align-items:flex-start; justify-content:space-between; gap:16px; margin-bottom:16px; }
  h2 { font-size:17px; margin:0 0 5px; }
  small, .note, .empty, dt { color:var(--muted-foreground); font-size:11px; }
  .badge { flex-shrink:0; padding:3px 9px; border-radius:12px; border:1px solid var(--line); color:var(--muted-foreground); font-size:11px; }
  .badge.on { color:var(--ring); border-color:var(--ring); }
  .grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,220px),1fr)); gap:12px; }
  label { display:flex; flex-direction:column; gap:5px; color:var(--muted-foreground); font-size:11px; }
  label.wide { grid-column:1/-1; }
  .path-row { display:flex; gap:8px; }
  .path-row input { flex:1; }
  input:not([type="checkbox"]) {
    font:inherit; color:var(--text); background:var(--surface); border:1px solid var(--line);
    border-radius:12px; padding:7px 10px; min-width:0;
  }
  input:focus-visible { outline:1px solid var(--ring); outline-offset:1px; }
  .check { flex-direction:row; align-items:center; gap:8px; color:var(--text); font-size:12px; }
  .check input { accent-color:var(--ring); }
  .note { margin:14px 0 0; line-height:1.5; }
  .warning { color:var(--warning); font-size:11px; margin:10px 0 0; }
  .actions { display:flex; flex-wrap:wrap; gap:8px; margin-top:16px; }
  .ok { color:var(--ring); font-size:11px; margin:10px 0 0; }
  .error { color:var(--error); font-size:11px; margin:10px 0 0; }
  .summary { display:grid; grid-template-columns:auto 1fr; gap:5px 16px; margin:16px 0 0; font-size:11px; }
  dd { margin:0; overflow-wrap:anywhere; }
  .mono { font-family:ui-monospace,SFMono-Regular,Menlo,monospace; }
  .conflicts { display:grid; gap:10px; }
  .conflict { padding:14px; border:1px solid var(--line); border-radius:14px; background:var(--surface); }
  .conflict-title { display:flex; justify-content:space-between; gap:12px; align-items:baseline; }
  .sides { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,180px),1fr)); gap:10px; margin-top:10px; }
  .sides p { margin:3px 0 0; font-size:12px; overflow-wrap:anywhere; }
  .conflict .actions { margin-top:10px; }

  h3 { font-size:13px; margin:22px 0 10px; padding-top:16px; border-top:1px solid var(--line); }
  h4 { font-size:11px; margin:0 0 7px; color:var(--muted-foreground); text-transform:uppercase; letter-spacing:.04em; }
  .preview { margin-top:18px; padding:14px; border:1px solid var(--line); border-radius:14px; background:var(--surface); }
  .preview-grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,210px),1fr)); gap:14px; margin:12px 0; }
  .pick { display:flex; align-items:center; gap:7px; padding:2px 0; color:var(--text); font-size:11px; }
  .pick small { margin-left:auto; color:var(--muted-foreground); text-align:right; }
  .pick.blocked { opacity:.55; }
  .pick input { accent-color:var(--ring); }
</style>
