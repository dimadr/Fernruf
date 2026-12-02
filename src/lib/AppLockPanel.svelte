<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { lockTimeouts, timeoutLabel, validPin, type LockStatus } from './app-lock';

  let status = $state<LockStatus>();
  let timeout = $state(300);
  let biometric = $state(false);
  let pin = $state('');
  let confirmation = $state('');
  let current = $state('');
  let newPin = $state('');
  let newConfirmation = $state('');
  let busy = $state(false);
  let error = $state('');
  let message = $state('');

  function apply(next: LockStatus) {
    status = next;
    timeout = next.timeout_secs;
    biometric = next.biometric_available ? next.biometric : false;
    window.dispatchEvent(new CustomEvent('fernruf-applock-changed'));
  }

  async function refresh() {
    try {
      apply(await invoke<LockStatus>('applock_status'));
    } catch (e) {
      error = String(e);
    }
  }

  onMount(refresh);

  async function setup() {
    error = '';
    message = '';
    if (!validPin(pin)) { error = 'PIN должен состоять из 6 цифр'; return; }
    if (pin !== confirmation) { error = 'PIN и подтверждение не совпадают'; return; }
    busy = true;
    try {
      apply(await invoke<LockStatus>('applock_setup', {
        pin, timeoutSecs: timeout, biometric
      }));
      pin = '';
      confirmation = '';
      message = 'App Lock включён';
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function update() {
    error = '';
    message = '';
    if (newPin && !validPin(newPin)) { error = 'Новый PIN должен состоять из 6 цифр'; return; }
    if (newPin && newPin !== newConfirmation) { error = 'Новый PIN и подтверждение не совпадают'; return; }
    busy = true;
    try {
      apply(await invoke<LockStatus>('applock_update', {
        currentPin: current,
        newPin: newPin || null,
        timeoutSecs: timeout,
        biometric
      }));
      current = '';
      newPin = '';
      newConfirmation = '';
      message = 'Настройки App Lock обновлены';
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function disable() {
    error = '';
    message = '';
    if (!current) { error = 'Введите текущий PIN'; return; }
    busy = true;
    try {
      apply(await invoke<LockStatus>('applock_disable', { currentPin: current }));
      current = '';
      pin = '';
      confirmation = '';
      message = 'App Lock отключён';
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<article class="card">
  <div class="head">
    <div>
      <h2>App Lock</h2>
      <small>PIN из 6 цифр и Touch ID. Состояние блокировки контролирует Rust-бэкенд.</small>
    </div>
    <span class="badge" class:on={status?.configured}>
      {status?.configured ? 'Включён' : 'Отключён'}
    </span>
  </div>

  {#if !status}
    <p class="empty">Загрузка…</p>
  {:else if !status.configured}
    <div class="grid">
      <label>PIN (6 цифр)
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={pin} />
      </label>
      <label>Повторите PIN
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={confirmation} />
      </label>
      <label>Автоблокировка
        <select disabled={busy} bind:value={timeout}>
          {#each lockTimeouts as seconds}<option value={seconds}>{timeoutLabel(seconds)}</option>{/each}
        </select>
      </label>
      <label class="check">
        <input disabled={busy || !status.biometric_available} type="checkbox" bind:checked={biometric} />
        Разблокировка через Touch ID
      </label>
    </div>
    {#if !status.biometric_available}
      <p class="note">Touch ID недоступен или не настроен на этом Mac. PIN продолжит работать.</p>
    {:else}
      <p class="note">Таймер бездействия, блокировка macOS и выход из сна блокируют приложение. Cmd+L блокирует вручную.</p>
    {/if}
    <div class="actions">
      <button class="primary" disabled={busy || !validPin(pin) || pin !== confirmation} onclick={setup}>
        {busy ? 'Сохранение…' : 'Включить App Lock'}
      </button>
    </div>
  {:else}
    <div class="grid">
      <label class="wide">Текущий PIN (для изменения или отключения)
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="current-password" bind:value={current} />
      </label>
      <label>Автоблокировка
        <select disabled={busy} bind:value={timeout}>
          {#each lockTimeouts as seconds}<option value={seconds}>{timeoutLabel(seconds)}</option>{/each}
        </select>
      </label>
      <label class="check">
        <input disabled={busy || !status.biometric_available} type="checkbox" bind:checked={biometric} />
        Разблокировка через Touch ID
      </label>
      <label>Новый PIN (необязательно)
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={newPin} />
      </label>
      <label>Повторите новый PIN
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={newConfirmation} />
      </label>
    </div>
    <p class="note">Таймер бездействия, блокировка macOS, выход из сна и Cmd+L блокируют приложение. Активные SSH-сессии и передачи файлов не разрываются; ввод и новые операции блокируются.</p>
    <div class="actions">
      <button class="primary" disabled={busy || !current || (!!newPin && (!validPin(newPin) || newPin !== newConfirmation))} onclick={update}>
        {busy ? 'Сохранение…' : 'Сохранить изменения'}
      </button>
      <button disabled={busy || !current} onclick={disable}>Отключить App Lock</button>
    </div>
  {/if}

  {#if message}<p class="ok" role="status">{message}</p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if status?.error}<p class="error" role="alert">{status.error}</p>{/if}
</article>

<style>
  .card { padding:20px; background:var(--panel); border:1px solid var(--line); border-radius:18px; }
  .head { display:flex; align-items:flex-start; justify-content:space-between; gap:16px; margin-bottom:16px; }
  h2 { font-size:17px; margin:0 0 5px; }
  small, .note, .empty { color:var(--muted); font-size:11px; }
  .badge { flex-shrink:0; padding:3px 9px; border-radius:12px; border:1px solid var(--line); color:var(--muted); font-size:11px; }
  .badge.on { color:var(--accent); border-color:var(--accent); }
  .grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,220px),1fr)); gap:12px; }
  label { display:flex; flex-direction:column; gap:5px; color:var(--muted); font-size:11px; }
  label.wide { grid-column:1/-1; }
  input:not([type="checkbox"]), select, button {
    font:inherit; color:var(--text); background:var(--surface); border:1px solid var(--line);
    border-radius:12px; padding:7px 10px; min-width:0;
  }
  input:focus-visible, button:focus-visible { outline:1px solid var(--accent); outline-offset:1px; }
  .check { flex-direction:row; align-items:center; gap:8px; color:var(--text); font-size:12px; align-self:end; }
  .check input { accent-color:var(--accent); }
  .note { margin:14px 0 0; line-height:1.5; }
  .actions { display:flex; flex-wrap:wrap; gap:8px; margin-top:16px; }
  button { cursor:pointer; font-size:12px; padding:6px 11px; }
  button:hover { filter:brightness(1.13); }
  button:disabled { opacity:.5; cursor:default; }
  button.primary { color:var(--active-text); background:var(--active); border-color:var(--active); }
  .ok { color:var(--accent); font-size:11px; margin:10px 0 0; }
  .error { color:var(--error); font-size:11px; margin:10px 0 0; }
</style>
