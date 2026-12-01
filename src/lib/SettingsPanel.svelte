<script lang="ts">
  import type { Choice } from './sync-view';
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';

  type Profile = { id: string; alias: string; group?: string };
  type Group = { id: string; name: string };
  type SyncedState = { profiles: Profile[]; groups: Group[]; settings: Record<string, unknown> };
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
    discovered: string[];
    settings: Record<string, unknown>;
  };
  type Dashboard = {
    ready: boolean;
    stateToken: string | null;
    profiles: { alias: string; group?: string }[];
    discovered: string[];
    settings: Record<string, unknown>;
  };

  let { dashboard, apply, busy = $bindable(false) }: { dashboard: Dashboard; apply: (state: SyncedState, token: string | null, recovering?: boolean, choice?: Choice) => boolean; busy?:boolean } = $props();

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
    if (typeof object.alias === 'string') return typeof object.group === 'string' ? object.alias + ' · ' + object.group : object.alias;
    if (typeof object.name === 'string') return object.name;
    if (typeof object.key === 'string') return `${object.key}: ${JSON.stringify(object.value)}`;
    return JSON.stringify(value);
  }
</script>

<section class="settings" aria-label="Настройки синхронизации">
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
        <input disabled={busy} bind:value={remotePath} placeholder="/home/user/.ssh-manager/sync.bin"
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
</style>
