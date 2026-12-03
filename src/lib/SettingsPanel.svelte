<script lang="ts">
  import type { Choice } from './sync-view';
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
  import { joinDirectory, parentDirectory } from './backup-path';
  import AppLockPanel from './AppLockPanel.svelte';

  type Profile = { id: string; alias: string; group?: string };
  type Group = { id: string; name: string; parent?: string | null };
  type SyncedState = { profiles: Profile[]; groups: Group[]; favourites?: string[]; settings: Record<string, unknown> };
  type Conflict = {
    id: string; kind: string; title: string; local: unknown; remote: unknown;
    local_deleted: boolean; remote_deleted: boolean; detected_at: number;
  };
  type SyncStatus = {
    state_token: string | null;
    enabled: boolean; configured: boolean; host: string; port: number; username: string;
    remote_path: string; device_id: string; passphrase_cached: boolean;
    last_success: number | null; last_revision: number | null; last_error: string | null;
    conflicts: Conflict[]; state: SyncedState;
  };
  type SyncOutcome = { published: boolean; status: SyncStatus };
  type LocalInput = {
    authoritative: boolean;
    profiles: { alias: string; group?: string }[];
    groups: { id: string; name: string; parent?: string }[];
    favourites: string[];
    discovered: string[];
    settings: Record<string, unknown>;
  };
  type Dashboard = {
    ready: boolean;
    stateToken: string | null;
    profiles: { alias: string; group?: string }[];
    groups: { id: string; name: string; parent?: string }[];
    favourites: string[];
    discovered: string[];
    settings: Record<string, unknown>;
  };

  type KeyCandidate = { path: string; bytes: number; has_public: boolean };
  type PreviewFile = { path: string; bytes: number; exists: boolean; blocked?: string };
  type PreviewKey = {
    path: string; bytes: number; has_public: boolean;
    exists: boolean; public_exists: boolean; blocked?: string;
  };
  type BackupPreview = {
    token: string; created_at: number; app_version: string;
    profiles: string[]; groups: string[]; settings: string[];
    config: PreviewFile[]; keys: PreviewKey[];
  };
  type BackupExportResult = {
    path: string; bytes: number; profiles: number; groups: number;
    settings: number; config_files: number; keys: number;
  };
  type BackupImportResult = {
    profiles: { alias: string; group?: string }[];
    groups: { id?: string; name: string; parent?: string | null }[];
    favourites: string[];
    settings: Record<string, unknown>;
    written: string[]; keys_written: string[];
    journal: { path: string; action: string }[];
  };
  type ImportSelection = {
    profiles: string[]; groups: string[]; settings: string[];
    config: string[]; keys: string[];
  };

  let { dashboard, apply, applyImport, busy = $bindable(false) }: {
    dashboard: Dashboard;
    apply: (state: SyncedState, token: string | null, recovering?: boolean, choice?: Choice) => boolean;
    applyImport: (result: { profiles: { alias: string; group?: string }[];
      groups?: { id?: string; name: string; parent?: string | null }[]; favourites?: string[];
      settings: Record<string, unknown> }) => void;
    busy?: boolean;
  } = $props();

  let enabled = $state(false);
  let host = $state('');
  let port = $state(22);
  let username = $state('');
  let remotePath = $state('');
  let passphrase = $state('');
  let status = $state<SyncStatus>();
  let message = $state('');
  let error = $state('');
  let loaded = $state(false);
  let viewConflict = $state(false);

  function config() {
    return { enabled, host, port: Number(port) || 0, username, remote_path: remotePath.trim() };
  }

  function local(): LocalInput {
    return {
      authoritative: dashboard.ready,
      profiles: dashboard.profiles,
      groups: dashboard.groups,
      favourites: dashboard.favourites,
      discovered: dashboard.discovered,
      settings: dashboard.settings
    };
  }

  function fill(next: SyncStatus) {
    enabled = next.enabled;
    host = next.host;
    port = next.port;
    username = next.username;
    remotePath = next.remote_path;
  }

  function saved(value: SyncStatus) {
    const {enabled,host,port,username,remote_path}=value;
    return {enabled,host,port,username,remote_path};
  }

  let dirty = $derived(!status || JSON.stringify(config()) !== JSON.stringify(saved(status)));
  function restore(value: SyncStatus, choice?: Choice) {
    if (dashboard.ready && value.state_token && value.state_token !== dashboard.stateToken) {
      viewConflict = !apply(value.state, value.state_token, true, choice);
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

  async function save() {
    busy = true; error = ''; message = '';
    try {
      status = await invoke<SyncStatus>('sync_save_config', { config: config(), expected: saved(status!) });
      fill(status);
      passphrase = '';
      message = status.enabled ? 'Синхронизация включена' : 'Настройки сохранены';
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function test() {
    busy = true; error = ''; message = '';
    try {
      const result = await invoke<{ container_size: number | null; container_exists: boolean }>(
        'sync_test_connection', { config: config() });
      message = result.container_exists
        ? `Соединение установлено. Контейнер найден (${result.container_size ?? 0} байт).`
        : 'Соединение установлено. Удалённый контейнер ещё не создан.';
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function syncNow() {
    busy = true; error = ''; message = '';
    try {
      if (!status || dirty || !dashboard.ready) return;
      if (status.state_token !== dashboard.stateToken && status.state_token) {
        restore(status);
        if (!viewConflict) message = 'Восстановлено локальное состояние. Повторите синхронизацию.';
        return;
      }
      await publish(status);
    } catch (e) {
      error = String(e);
      await reload();
    } finally { busy = false; }
  }

  async function publish(previous: SyncStatus) {
    const args = {local: local(), passphrase: passphrase || null,
      config: saved(previous), stateToken: previous.state_token};
    passphrase = '';
    const outcome = await invoke<SyncOutcome>('sync_now', args);
    status = outcome.status;
    apply(status.state, status.state_token);
    message = outcome.published ? 'Изменения опубликованы на SFTP-сервере' : 'Обмен завершён без публикации';
    if (status.conflicts.length) message += `. Конфликтов: ${status.conflicts.length}`;
  }

  async function resolve(conflict: Conflict, useRemote: boolean) {
    busy = true; error = ''; message = '';
    try {
      const next = await invoke<SyncStatus>('sync_resolve_conflict', {
        id: conflict.id, useRemote, config: saved(status!), stateToken: dashboard.stateToken
      });
      status = next;
      apply(next.state, next.state_token);
      if (useRemote) message = 'Принята версия с сервера';
      else await publish(next);
    } catch (e) { error = String(e); await reload(); }
    finally { busy = false; }
  }

  async function forget() {
    try {
      await invoke('sync_forget_passphrase');
      passphrase = '';
      if (status) status = { ...status, passphrase_cached: false };
      message = 'Парольная фраза удалена из памяти';
    } catch (e) { error = String(e); }
  }

  function when(at: number | null | undefined) {
    return at ? new Date(at * 1000).toLocaleString() : '—';
  }

  function describe(value: unknown, deleted: boolean) {
    if (deleted) return 'Удалено';
    if (value === null || value === undefined) return '—';
    const object = value as Record<string, unknown>;
    if (typeof object.alias === 'string') return typeof object.group === 'string' ? object.alias + ' · группа' : object.alias;
    if (typeof object.name === 'string') return typeof object.parent === 'string' ? object.name + ' → вложенная' : object.name;
    if (typeof object.key === 'string') return `${object.key}: ${JSON.stringify(object.value)}`;
    return JSON.stringify(value);
  }

  function defaultBackupPath() {
    const now = new Date();
    const pad = (value: number) => String(value).padStart(2, '0');
    return `~/fernruf-backup-${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}.fernbackup`;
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
        title: 'Экспорт резервной копии Fernruf',
        defaultPath: current && !current.startsWith('~/') ? current : suggestedExportPath(),
        filters: [{ name: 'Резервная копия Fernruf', extensions: ['fernbackup'] }],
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

  async function chooseImportPath() {
    importError = '';
    try {
      const selected = await openDialog({
        title: 'Импорт резервной копии Fernruf',
        multiple: false,
        directory: false,
        defaultPath: rememberedDirectory() || undefined,
        filters: [{ name: 'Резервная копия Fernruf', extensions: ['fernbackup'] }]
      });
      if (typeof selected === 'string') {
        importPath = selected;
        rememberDirectory(selected);
        preview = undefined;
        importMessage = '';
      }
    } catch (e) {
      importError = String(e);
    }
  }

  function bytes(value: number) {
    return value < 1024 ? `${value} Б` : `${(value / 1024).toFixed(1)} КБ`;
  }

  function toggle(list: string[], value: string) {
    return list.includes(value) ? list.filter(item => item !== value) : [...list, value];
  }

  let backupPath = $state(defaultBackupPath());
  let includeConfig = $state(true);
  let includeKeys = $state(false);
  let keyCandidates = $state<KeyCandidate[]>([]);
  let keySelection = $state<string[]>([]);
  let backupPassphrase = $state('');
  let backupConfirmation = $state('');
  let backupBusy = $state(false);
  let exportMessage = $state('');
  let exportError = $state('');
  let importPath = $state('');
  let importPassphrase = $state('');
  let preview = $state<BackupPreview>();
  let previewSelection = $state<ImportSelection>({ profiles: [], groups: [], settings: [], config: [], keys: [] });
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
    previewSelection.profiles.length + previewSelection.groups.length + previewSelection.settings.length
    + previewSelection.config.length + previewSelection.keys.length
  );

  async function loadKeyCandidates() {
    if (keyCandidates.length || backupBusy) return;
    backupBusy = true;
    exportError = '';
    try {
      keyCandidates = await invoke<KeyCandidate[]>('backup_key_candidates');
    } catch (e) {
      exportError = String(e);
    } finally {
      backupBusy = false;
    }
  }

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
          include_config: includeConfig,
          include_keys: includeKeys,
          keys: keySelection
        }
      });
      exportMessage = `Архив создан: ${result.path} (${bytes(result.bytes)}). Профилей: ${result.profiles}, файлов SSH: ${result.config_files}, ключей: ${result.keys}.`;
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
    backupBusy = true;
    importError = '';
    importMessage = '';
    preview = undefined;
    try {
      const next = await invoke<BackupPreview>('backup_preview', {
        path: importPath.trim(), passphrase: importPassphrase
      });
      rememberDirectory(importPath);
      preview = next;
      previewSelection = {
        profiles: [...next.profiles],
        groups: [],
        settings: [...next.settings],
        config: next.config.filter(file => !file.blocked).map(file => file.path),
        keys: next.keys.filter(key => !key.blocked).map(key => key.path)
      };
      overwriteConfig = false;
      overwriteKeys = false;
      importMessage = `Архив от ${new Date(next.created_at * 1000).toLocaleString()} (версия ${next.app_version}).`;
    } catch (e) {
      importError = String(e);
    } finally {
      backupBusy = false;
    }
  }

  async function runImport() {
    if (!preview) return;
    backupBusy = true;
    importError = '';
    importMessage = '';
    try {
      const result = await invoke<BackupImportResult>('backup_import', {
        token: preview.token,
        selection: previewSelection,
        overwriteConfig,
        overwriteKeys
      });
      applyImport({ profiles: result.profiles, groups: result.groups, favourites: result.favourites, settings: result.settings });
      importMessage = `Импортировано: профилей ${result.profiles.length}, групп ${result.groups.length}, файлов SSH ${result.written.length}, ключей ${result.keys_written.length}. Журнал: ${result.journal.length} записей.`;
      preview = undefined;
      importPassphrase = '';
    } catch (e) {
      importError = String(e);
    } finally {
      backupBusy = false;
    }
  }
</script>

<section class="settings" aria-label="Настройки синхронизации">
  <AppLockPanel />

  <article class="card">
    <div class="head">
      <div>
        <h2>Синхронизация</h2>
        <small>Зашифрованный контейнер на вашем SFTP-сервере. По умолчанию отключена.</small>
      </div>
      <span class="badge" class:on={status?.enabled}>
        {status?.enabled ? 'Включена' : 'Отключена'}
      </span>
    </div>

    <div class="grid">
      <label class="wide">
        <span class="check">
          <input disabled={busy} type="checkbox" bind:checked={enabled} />
          Включить синхронизацию
        </span>
      </label>
      <label>SFTP Host
        <input disabled={busy} bind:value={host} placeholder="sftp.example.com" autocomplete="off" spellcheck="false" />
      </label>
      <label>Port
        <input disabled={busy} type="number" min="1" max="65535" bind:value={port} />
      </label>
      <label>Username
        <input disabled={busy} bind:value={username} autocomplete="off" spellcheck="false" />
      </label>
      <label class="wide">Remote Path
        <input disabled={busy} bind:value={remotePath} placeholder="/home/user/.fernruf/sync.bin"
          autocomplete="off" spellcheck="false" />
      </label>
      <label class="wide">Encryption Passphrase
        <input disabled={busy} type="password" bind:value={passphrase} autocomplete="new-password" spellcheck="false"
          placeholder={status?.passphrase_cached ? 'Парольная фраза уже в памяти' : 'Введите парольную фразу'} />
      </label>
    </div>

    <div class="note">
      Парольная фраза хранится только в памяти приложения и никогда не записывается на диск.
      Сервер получает только зашифрованный контейнер. SSH-ключи и пароли не синхронизируются.
    </div>

    {#if !dashboard.ready}
      <p class="warning" role="status">Дождитесь загрузки списка серверов, чтобы синхронизация не приняла неполный список за удаления.</p>
    {/if}

    <div class="actions">
      <button disabled={busy || !host || !username || !remotePath} onclick={test}>Проверить соединение</button>
      <button disabled={busy || !loaded} onclick={save}>Сохранить</button>
      <button class="primary" disabled={busy || viewConflict || dirty || !status?.enabled || !dashboard.ready} onclick={syncNow}>
        {busy ? 'Выполняется…' : 'Синхронизировать сейчас'}
      </button>
      {#if status?.passphrase_cached}
        <button disabled={busy} onclick={forget}>Забыть парольную фразу</button>
      {/if}
    </div>

    {#if viewConflict && status}
      <p class="warning" role="alert">Интервал или тема изменены одновременно в двух окнах. Какие значения сохранить для спорных настроек?</p>
      <div class="actions">
        <button disabled={busy} onclick={() => restore(status!, 'local')}>Из этого окна</button>
        <button disabled={busy} onclick={() => restore(status!, 'saved')}>Из локальной базы</button>
      </div>
    {/if}
    {#if message}<p class="ok" role="status">{message}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}

    <dl class="summary">
      <dt>Последняя успешная синхронизация</dt><dd>{when(status?.last_success)}</dd>
      <dt>Последняя версия контейнера</dt><dd>{status?.last_revision ?? '—'}</dd>
      <dt>Это устройство</dt><dd class="mono">{status?.device_id ?? '—'}</dd>
      {#if status?.last_error}
        <dt>Последняя ошибка</dt><dd class="error">{status.last_error}</dd>
      {/if}
    </dl>
  </article>

  <article class="card">
    <div class="head">
      <div>
        <h2>Конфликты</h2>
        <small>Ни одна сторона не перезаписывается автоматически.</small>
      </div>
      <span class="badge" class:on={status?.conflicts.length}>{status?.conflicts.length ?? 0}</span>
    </div>
    {#if status?.conflicts.length}
      <div class="conflicts">
        {#each status.conflicts as conflict (conflict.id)}
          <div class="conflict">
            <div class="conflict-title">
              <strong>{conflict.title}</strong>
              <small>{conflict.kind} · {when(conflict.detected_at)}</small>
            </div>
            <div class="sides">
              <div><small>Локально</small><p>{describe(conflict.local, conflict.local_deleted)}</p></div>
              <div><small>На сервере</small><p>{describe(conflict.remote, conflict.remote_deleted)}</p></div>
            </div>
            <div class="actions">
              <button disabled={busy || dirty || !status?.enabled || !dashboard.ready || dashboard.stateToken !== status?.state_token} onclick={() => resolve(conflict, false)}>Оставить локальную</button>
              <button disabled={busy || dirty || !status?.enabled || !dashboard.ready || dashboard.stateToken !== status?.state_token} onclick={() => resolve(conflict, true)}>Принять серверную</button>
            </div>
          </div>
        {/each}
      </div>
    {:else}
      <p class="empty">Конфликтов нет.</p>
    {/if}
  </article>

  <article class="card">
    <div class="head">
      <div>
        <h2>Резервная копия</h2>
        <small>Один зашифрованный файл .fernbackup: профили, настройки, SSH config и выбранные ключи. По умолчанию ключи не включаются.</small>
      </div>
      <span class="badge">Fernruf 0.6.3</span>
    </div>

    <h3>Экспорт</h3>
    <div class="grid">
      <label class="wide">Путь архива
        <div class="path-row">
          <input disabled={backupBusy} bind:value={backupPath} placeholder="~/fernruf-backup.fernbackup"
            autocomplete="off" spellcheck="false" />
          <button type="button" disabled={backupBusy || busy} onclick={chooseExportPath}>Выбрать…</button>
        </div>
      </label>
      <label class="wide">Парольная фраза (не менее 20 символов)
        <input disabled={backupBusy} type="password" bind:value={backupPassphrase}
          autocomplete="new-password" spellcheck="false" />
      </label>
      <label class="wide">Повторите парольную фразу
        <input disabled={backupBusy} type="password" bind:value={backupConfirmation}
          autocomplete="new-password" spellcheck="false" />
      </label>
      <label class="wide check">
        <input disabled={backupBusy} type="checkbox" bind:checked={includeConfig} />
        Включить SSH config (~/.ssh/config и подключённые Include)
      </label>
      <label class="wide check">
        <input disabled={backupBusy} type="checkbox" bind:checked={includeKeys}
          onchange={() => void loadKeyCandidates()} />
        Включить приватные SSH-ключи (явно выбранные)
      </label>
    </div>

    {#if includeKeys}
      <div class="preview-list">
        {#if keyCandidates.length}
          {#each keyCandidates as candidate (candidate.path)}
            <label class="pick">
              <input disabled={backupBusy} type="checkbox"
                checked={keySelection.includes(candidate.path)}
                onchange={() => keySelection = toggle(keySelection, candidate.path)} />
              <span class="mono">{candidate.path}</span>
              <small>{bytes(candidate.bytes)}{candidate.has_public ? ' · + .pub' : ''}</small>
            </label>
          {/each}
        {:else}
          <p class="empty">Ключи не найдены или ещё загружаются.</p>
        {/if}
      </div>
      <p class="warning">Приватные ключи попадут в архив. Храните архив и парольную фразу в безопасном месте.</p>
    {/if}

    <div class="actions">
      <button class="primary" disabled={backupBusy || busy || !backupPath.trim() || backupPassphrase.length < 20 || backupPassphrase !== backupConfirmation} onclick={doExport}>
        {backupBusy ? 'Выполняется…' : 'Экспортировать'}
      </button>
    </div>
    {#if exportMessage}<p class="ok" role="status">{exportMessage}</p>{/if}
    {#if exportError}<p class="error" role="alert">{exportError}</p>{/if}

    <h3>Импорт</h3>
    <div class="grid">
      <label class="wide">Путь к архиву
        <div class="path-row">
          <input disabled={backupBusy} bind:value={importPath} placeholder="~/fernruf-backup.fernbackup"
            autocomplete="off" spellcheck="false" />
          <button type="button" disabled={backupBusy || busy} onclick={chooseImportPath}>Выбрать…</button>
        </div>
      </label>
      <label class="wide">Парольная фраза
        <input disabled={backupBusy} type="password" bind:value={importPassphrase}
          autocomplete="current-password" spellcheck="false" />
      </label>
    </div>
    <div class="actions">
      <button disabled={backupBusy || busy || !importPath.trim() || importPassphrase.length < 20} onclick={inspectArchive}>
        Проверить архив
      </button>
    </div>
    {#if importMessage}<p class="ok" role="status">{importMessage}</p>{/if}
    {#if importError}<p class="error" role="alert">{importError}</p>{/if}

    {#if preview}
      <div class="preview">
        <p class="note">Выберите, что импортировать. Существующие файлы не перезаписываются без отдельного подтверждения.</p>
        <div class="preview-grid">
          <section>
            <h4>Профили ({preview.profiles.length})</h4>
            {#if preview.profiles.length}
              {#each preview.profiles as name (name)}
                <label class="pick">
                  <input disabled={backupBusy} type="checkbox"
                    checked={previewSelection.profiles.includes(name)}
                    onchange={() => previewSelection.profiles = toggle(previewSelection.profiles, name)} />
                  <span class="mono">{name}</span>
                </label>
              {/each}
            {:else}<p class="empty">Нет</p>{/if}
          </section>

          <section>
            <h4>Настройки ({preview.settings.length})</h4>
            {#if preview.settings.length}
              {#each preview.settings as name (name)}
                <label class="pick">
                  <input disabled={backupBusy} type="checkbox"
                    checked={previewSelection.settings.includes(name)}
                    onchange={() => previewSelection.settings = toggle(previewSelection.settings, name)} />
                  <span class="mono">{name}</span>
                </label>
              {/each}
            {:else}<p class="empty">Нет</p>{/if}
          </section>

          <section>
            <h4>SSH config ({preview.config.length})</h4>
            {#if preview.config.length}
              {#each preview.config as file (file.path)}
                <label class="pick" class:blocked={!!file.blocked}>
                  <input disabled={backupBusy || !!file.blocked} type="checkbox"
                    checked={previewSelection.config.includes(file.path)}
                    onchange={() => previewSelection.config = toggle(previewSelection.config, file.path)} />
                  <span class="mono">{file.path}</span>
                  <small>{bytes(file.bytes)}{file.exists ? ' · существует' : ''}{file.blocked ? ` · ${file.blocked}` : ''}</small>
                </label>
              {/each}
            {:else}<p class="empty">Нет</p>{/if}
          </section>

          <section>
            <h4>SSH-ключи ({preview.keys.length})</h4>
            {#if preview.keys.length}
              {#each preview.keys as key (key.path)}
                <label class="pick" class:blocked={!!key.blocked}>
                  <input disabled={backupBusy || !!key.blocked} type="checkbox"
                    checked={previewSelection.keys.includes(key.path)}
                    onchange={() => previewSelection.keys = toggle(previewSelection.keys, key.path)} />
                  <span class="mono">{key.path}</span>
                  <small>{bytes(key.bytes)}{key.has_public ? ' · + .pub' : ''}{key.exists || key.public_exists ? ' · существует' : ''}{key.blocked ? ` · ${key.blocked}` : ''}</small>
                </label>
              {/each}
            {:else}<p class="empty">Нет</p>{/if}
          </section>
        </div>

        {#if configConflicts.length || keyConflicts.length}
          <p class="warning" role="alert">Совпадающие файлы: {[...configConflicts.map(file => file.path), ...keyConflicts.map(key => key.path)].join(', ')}.</p>
          {#if configConflicts.length}
            <label class="check">
              <input disabled={backupBusy} type="checkbox" bind:checked={overwriteConfig} />
              Перезаписать существующие файлы SSH config
            </label>
          {/if}
          {#if keyConflicts.length}
            <label class="check">
              <input disabled={backupBusy} type="checkbox" bind:checked={overwriteKeys} />
              Перезаписать существующие SSH-ключи
            </label>
          {/if}
        {/if}

        <div class="actions">
          <button class="primary" disabled={backupBusy || selectionCount === 0 || (configConflicts.length > 0 && !overwriteConfig) || (keyConflicts.length > 0 && !overwriteKeys)} onclick={runImport}>
            {backupBusy ? 'Выполняется…' : 'Импортировать выбранное'}
          </button>
        </div>
      </div>
    {/if}
  </article>
</section>

<style>
  .settings { flex:1; min-height:0; overflow-y:auto; display:grid; gap:16px; align-content:start; }
  .card { padding:20px; background:var(--panel); border:1px solid var(--line); border-radius:18px; }
  .head { display:flex; align-items:flex-start; justify-content:space-between; gap:16px; margin-bottom:16px; }
  h2 { font-size:17px; margin:0 0 5px; }
  small, .note, .empty, dt { color:var(--muted); font-size:11px; }
  .badge { flex-shrink:0; padding:3px 9px; border-radius:12px; border:1px solid var(--line); color:var(--muted); font-size:11px; }
  .badge.on { color:var(--accent); border-color:var(--accent); }
  .grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,220px),1fr)); gap:12px; }
  label { display:flex; flex-direction:column; gap:5px; color:var(--muted); font-size:11px; }
  label.wide { grid-column:1/-1; }
  .path-row { display:flex; gap:8px; }
  .path-row input { flex:1; }
  .path-row button { flex-shrink:0; }
  input:not([type="checkbox"]), button {
    font:inherit; color:var(--text); background:var(--surface); border:1px solid var(--line);
    border-radius:12px; padding:7px 10px; min-width:0;
  }
  input:focus-visible, button:focus-visible { outline:1px solid var(--accent); outline-offset:1px; }
  .check { flex-direction:row; align-items:center; gap:8px; color:var(--text); font-size:12px; }
  .check input { accent-color:var(--accent); }
  .note { margin:14px 0 0; line-height:1.5; }
  .warning { color:#d5b66a; font-size:11px; margin:10px 0 0; }
  .actions { display:flex; flex-wrap:wrap; gap:8px; margin-top:16px; }
  button { cursor:pointer; font-size:12px; padding:6px 11px; }
  button:hover { filter:brightness(1.13); }
  button:disabled { opacity:.5; cursor:default; }
  button.primary { color:var(--active-text); background:var(--active); border-color:var(--active); }
  .ok { color:var(--accent); font-size:11px; margin:10px 0 0; }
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
  h4 { font-size:11px; margin:0 0 7px; color:var(--muted); text-transform:uppercase; letter-spacing:.04em; }
  .preview { margin-top:18px; padding:14px; border:1px solid var(--line); border-radius:14px; background:var(--surface); }
  .preview-grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,210px),1fr)); gap:14px; margin:12px 0; }
  .preview-list { display:grid; gap:4px; margin-top:10px; }
  .pick { display:flex; align-items:center; gap:7px; padding:2px 0; color:var(--text); font-size:11px; }
  .pick small { margin-left:auto; color:var(--muted); text-align:right; }
  .pick.blocked { opacity:.55; }
  .pick input { accent-color:var(--accent); }
</style>
