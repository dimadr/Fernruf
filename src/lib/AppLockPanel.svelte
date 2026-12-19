<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { lockTimeouts, timeoutForm, validPin, type LockStatus } from './app-lock';
  import { backend, t } from './i18n/index.svelte';
  import { Button } from '$lib/components/ui/button';

  let { locked }: { locked: boolean } = $props();
  $effect(() => {
    if (locked) {
      pin = '';
      confirmation = '';
      current = '';
      newPin = '';
      newConfirmation = '';
    }
  });

  let status = $state<LockStatus>();
  const linux = $derived(status?.screen_ready !== undefined);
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
    if (!validPin(pin)) { error = t('applock.error.pin'); return; }
    if (pin !== confirmation) { error = t('applock.error.mismatch'); return; }
    busy = true;
    try {
      apply(await invoke<LockStatus>('applock_setup', {
        pin, timeoutSecs: timeout, biometric
      }));
      pin = '';
      confirmation = '';
      message = t('applock.enabled');
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function update() {
    error = '';
    message = '';
    if (newPin && !validPin(newPin)) { error = t('applock.error.newPin'); return; }
    if (newPin && newPin !== newConfirmation) { error = t('applock.error.newMismatch'); return; }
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
      message = t('applock.updated');
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function disable() {
    error = '';
    message = '';
    if (!current) { error = t('applock.error.current'); return; }
    busy = true;
    try {
      apply(await invoke<LockStatus>('applock_disable', { currentPin: current }));
      current = '';
      pin = '';
      confirmation = '';
      message = t('applock.disabled');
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
      <small>{status ? t(linux ? 'applock.linuxHint' : 'applock.hint') : ''}</small>
    </div>
    <span class="badge" class:on={status?.configured}>
      {status?.configured ? t('app.on') : t('app.off')}
    </span>
  </div>

  {#if !status}
    <p class="empty">{t('app.loading')}</p>
  {:else if status.screen_ready === false}
    <p class="note">{t('applock.screenWait')}</p>
    <Button type="button" variant="unstyled" class="fr-btn fr-btn-controls fr-btn-applock" onclick={refresh}>{t('applock.screenCheck')}</Button>
  {:else if !status.configured}
    <div class="grid">
      <label>{t('applock.pin')}
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={pin} />
      </label>
      <label>{t('applock.repeatPin')}
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={confirmation} />
      </label>
      <label>{t('applock.autolock')}
        <select disabled={busy} bind:value={timeout}>
          {#each lockTimeouts as seconds}{@const form = timeoutForm(seconds)}<option value={seconds}>{t(form.key, { n: form.n })}</option>{/each}
        </select>
      </label>
      {#if !linux}
      <label class="check">
        <input disabled={busy || !status.biometric_available} type="checkbox" bind:checked={biometric} />
        {t('applock.touchUnlock')}
      </label>
      {/if}
    </div>
    {#if linux}
      <p class="note">{t('applock.linuxNote')}</p>
    {:else if !status.biometric_available}
      <p class="note">{t('applock.touchUnavailable')}</p>
    {:else}
      <p class="note">{t('applock.note1')}</p>
    {/if}
    <div class="actions">
      <Button type="button" variant="unstyled" class="fr-btn fr-btn-controls fr-btn-applock fr-btn-primary" disabled={busy || !validPin(pin) || pin !== confirmation} onclick={setup}>
        {busy ? t('app.saving') : t('applock.enable')}
      </Button>
    </div>
  {:else}
    <div class="grid">
      <label class="wide">{t('applock.currentPin')}
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="current-password" bind:value={current} />
      </label>
      <label>{t('applock.autolock')}
        <select disabled={busy} bind:value={timeout}>
          {#each lockTimeouts as seconds}{@const form = timeoutForm(seconds)}<option value={seconds}>{t(form.key, { n: form.n })}</option>{/each}
        </select>
      </label>
      {#if !linux}
      <label class="check">
        <input disabled={busy || !status.biometric_available} type="checkbox" bind:checked={biometric} />
        {t('applock.touchUnlock')}
      </label>
      {/if}
      <label>{t('applock.newPin')}
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={newPin} />
      </label>
      <label>{t('applock.repeatNewPin')}
        <input disabled={busy} type="password" inputmode="numeric" maxlength="6"
          autocomplete="new-password" bind:value={newConfirmation} />
      </label>
    </div>
    <p class="note">{t(linux ? 'applock.linuxNote' : 'applock.note2')}</p>
    <div class="actions">
      <Button type="button" variant="unstyled" class="fr-btn fr-btn-controls fr-btn-applock fr-btn-primary" disabled={busy || !current || (!!newPin && (!validPin(newPin) || newPin !== newConfirmation))} onclick={update}>
        {busy ? t('app.saving') : t('applock.saveChanges')}
      </Button>
      <Button type="button" variant="unstyled" class="fr-btn fr-btn-controls fr-btn-applock" disabled={busy || !current} onclick={disable}>{t('applock.disable')}</Button>
    </div>
  {/if}

  {#if message}<p class="ok" role="status">{message}</p>{/if}
  {#if error}<p class="error" role="alert">{backend(error)}</p>{/if}
  {#if status?.error}<p class="error" role="alert">{status.error}</p>{/if}
</article>

<style>
  .card { padding:20px; background:var(--panel); border:1px solid var(--line); border-radius:18px; }
  .head { display:flex; align-items:flex-start; justify-content:space-between; gap:16px; margin-bottom:16px; }
  h2 { font-size:17px; margin:0 0 5px; }
  small, .note, .empty { color:var(--muted-foreground); font-size:11px; }
  .badge { flex-shrink:0; padding:3px 9px; border-radius:12px; border:1px solid var(--line); color:var(--muted-foreground); font-size:11px; }
  .badge.on { color:var(--ring); border-color:var(--ring); }
  .grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,220px),1fr)); gap:12px; }
  label { display:flex; flex-direction:column; gap:5px; color:var(--muted-foreground); font-size:11px; }
  label.wide { grid-column:1/-1; }
  .check { flex-direction:row; align-items:center; gap:8px; color:var(--text); font-size:12px; align-self:end; }
  .check input { accent-color:var(--ring); }
  .note { margin:14px 0 0; line-height:1.5; }
  .actions { display:flex; flex-wrap:wrap; gap:8px; margin-top:16px; }
  .ok { color:var(--ring); font-size:11px; margin:10px 0 0; }
  .error { color:var(--error); font-size:11px; margin:10px 0 0; }
</style>
